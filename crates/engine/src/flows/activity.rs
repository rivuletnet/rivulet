//! Volatile discovery by observed host. Only live application dispatch writes
//! here. History, aggregate rows and icon authorization are independent.
use super::{FlowEntry, FlowState, FlowTable, InsightServices, KnownDomain, Network, delta};
use crate::transfer::Dir;
use rivulet_control::types::{
    DomainSource, FlowTiming, InsightActivity, TimingStage, TrafficBytes,
};
use rivulet_core::addr::DomainName;
use std::{
    cmp::Reverse,
    collections::HashMap,
    sync::{Arc, Mutex, atomic::Ordering},
};

// Leave most of the default control frame for existing rows and sites,
// even with a full page of long names.
const PAGE: usize = 512;
const PAGE_BYTES: usize = rivulet_control::DEFAULT_MESSAGE_LIMIT / 8;
const RETAIN: usize = 1024;

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Pulses(u8);

impl Pulses {
    pub(super) fn observe(&mut self, bytes: TrafficBytes) {
        let n = bytes.uploaded_bytes.saturating_add(bytes.downloaded_bytes);
        match n {
            0 => {}
            1..=64 => self.0 = self.0.saturating_add(1),
            _ => self.0 = 0,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Sample {
    at: u64,
    id: u64,
    state: &'static str,
    pulses: Pulses,
    timing: VisitTiming,
    /// When it last got through: a connection received something and did not
    /// fail. Zero when none did.
    through: u64,
}

#[derive(Clone, Copy, Debug, Default)]
struct VisitTiming {
    routing_ms: Option<f64>,
    connect_ms: Option<f64>,
    reused: bool,
    failed_stage: Option<TimingStage>,
}

impl VisitTiming {
    fn from_flow(t: Option<&FlowTiming>) -> Self {
        let Some(t) = t else { return Self::default() };
        // Failed attempts carry the cause instead of partial stage durations.
        // Their full timeline remains available in the raw flow record.
        if t.failed_stage.is_some() {
            return Self {
                failed_stage: t.failed_stage,
                ..Self::default()
            };
        }
        Self {
            routing_ms: t.routing_ms,
            connect_ms: t.connect_ms.filter(|_| !t.reused),
            reused: t.reused,
            failed_stage: None,
        }
    }

    fn json_budget(self) -> usize {
        // Account for field names, separators and the longest finite f64 encoding.
        40 * usize::from(self.routing_ms.is_some())
            + 40 * usize::from(self.connect_ms.is_some())
            + 14 * usize::from(self.reused)
            + 27 * usize::from(self.failed_stage.is_some())
    }
}

impl Sample {
    fn rank(self) -> (bool, u64, u64) {
        (self.pulses.0 < 2, self.at, self.id)
    }

    fn merge(&mut self, mut next: Self) {
        let through = self.through.max(next.through);
        if (next.at, next.id) < (self.at, self.id) {
            self.through = through;
            return;
        }
        next.through = through;
        // Two consecutive tiny exchanges can also be separate connections.
        if next.id != self.id && self.pulses.0 > 0 && next.pulses.0 > 0 {
            next.pulses.0 = 2;
        }
        *self = next;
    }
}

#[derive(Debug)]
struct Pending {
    network: Arc<String>,
    host: Option<DomainName>,
    sample: Sample,
}

#[derive(Debug, Default)]
struct Completed {
    hosts: HashMap<(Arc<String>, DomainName), Sample>,
    since: u64,
    // Bounded separately even across arbitrarily many network changes.
    omitted: HashMap<Arc<String>, u64>,
    older_omission: Option<u64>,
}

impl Completed {
    fn expire(&mut self, since: u64) {
        if since > self.since {
            self.since = since;
            self.hosts.retain(|_, s| s.at >= since);
            self.omitted.retain(|_, at| *at >= since);
        }
    }

    fn reached(&self, network: &Arc<String>, host: &DomainName) -> bool {
        self.hosts
            .get(&(network.clone(), host.clone()))
            .is_some_and(|sample| sample.through != 0)
    }

    fn add(&mut self, network: &Arc<String>, host: &DomainName, sample: Sample) {
        self.expire(super::window_start(sample.at));
        if sample.at < self.since {
            return;
        }
        self.hosts
            .entry((network.clone(), host.clone()))
            .and_modify(|old| old.merge(sample))
            .or_insert(sample);
        if self.hosts.len() <= RETAIN {
            return;
        }
        // Evict in batches to amortize scans during high host churn.
        let mut ranks: Vec<_> = self.hosts.values().map(|s| s.rank()).collect();
        let (lower, cutoff, _) = ranks.select_nth_unstable(RETAIN / 8);
        // Several refused UDP destinations can share a millisecond and ID.
        let mut ties = 1 + lower.iter().filter(|rank| **rank == *cutoff).count();
        self.hosts.retain(|(net, _), s| {
            if s.rank() > *cutoff || (s.rank() == *cutoff && ties == 0) {
                return true;
            }
            if s.rank() == *cutoff {
                ties -= 1;
            }
            if self.omitted.len() >= 32 && !self.omitted.contains_key(net) {
                self.older_omission = self
                    .older_omission
                    .max(self.omitted.values().copied().max());
                self.omitted.clear();
            }
            let at = self.omitted.entry(net.clone()).or_default();
            *at = (*at).max(s.at);
            false
        });
    }
}

#[derive(Debug, Default)]
pub(crate) struct Index {
    // One per admitted TCP stream, bounded by the admission semaphore.
    pending: Mutex<HashMap<u64, Pending>>,
    completed: Mutex<Completed>,
}

pub(crate) struct Routing<'a>(&'a Index, u64);
impl Drop for Routing<'_> {
    fn drop(&mut self) {
        self.0.pending.lock().unwrap().remove(&self.1);
    }
}

impl Index {
    pub fn routing(
        &self,
        id: u64,
        network: Option<&Arc<String>>,
        host: Option<DomainName>,
        at: u64,
    ) -> Option<Routing<'_>> {
        let network = network?.clone();
        self.pending.lock().unwrap().insert(
            id,
            Pending {
                network,
                host,
                sample: Sample {
                    at,
                    id,
                    state: "routing",
                    pulses: Pulses::default(),
                    timing: VisitTiming::default(),
                    through: 0,
                },
            },
        );
        Some(Routing(self, id))
    }

    pub fn sniffed(&self, id: u64, name: &DomainName, at: u64) {
        if let Some(p) = self.pending.lock().unwrap().get_mut(&id) {
            p.host = Some(name.clone());
            p.sample.at = at;
        }
    }

    pub fn resolving(&self, id: u64, resolving: bool) {
        if let Some(p) = self.pending.lock().unwrap().get_mut(&id) {
            p.sample.state = if resolving { "resolving" } else { "routing" };
        }
    }

    pub fn rejected(&self, id: u64, network: &Arc<String>, domain: &KnownDomain, at: u64) {
        if domain.1 != DomainSource::Reverse {
            self.completed.lock().unwrap().add(
                network,
                &domain.0,
                Sample {
                    at,
                    id,
                    state: "rejected",
                    pulses: Pulses::default(),
                    timing: VisitTiming::default(),
                    through: 0,
                },
            );
        }
    }

    pub fn closed(&self, entry: &FlowEntry, timing: Option<&FlowTiming>, now: u64) {
        if let Some(network) = entry.network_arc()
            && let Some((host, mut sample)) = entry.host_sample(now)
        {
            // Only a measured failure stage indicates a network error.
            sample.timing = VisitTiming::from_flow(timing);
            let failed = sample.timing.failed_stage.is_some();
            if failed {
                sample.at = now;
                sample.pulses = Pulses::default();
            } else if entry.received() {
                sample.through = now;
            }
            sample.state = if failed { "failed" } else { "closed" };
            self.completed.lock().unwrap().add(network, host, sample);
        }
    }

    /// Share evidence only within this pass over the active flows. A name
    /// or a first reply learned later is visible on the next pass.
    pub fn batch<'a>(&'a self, active: &'a [Arc<FlowEntry>], now: u64) -> Batch<'a> {
        Batch {
            index: self,
            active,
            now,
            reached: None,
            #[cfg(test)]
            visits: Default::default(),
        }
    }

    /// Whether a failure to reach the host of `entry` says nothing of its
    /// site: the host has not been reached lately, while the site works
    /// through another. That is how it is with what the network or the node
    /// blocks, such as the statistics host of a site that opens fine. The
    /// site's own host always speaks for it.
    pub fn is_aside(&self, table: &FlowTable, entry: &FlowEntry, now: u64) -> bool {
        let Some((network, host, site)) = candidate(entry) else {
            return false;
        };
        let of_site = |name: &DomainName| crate::sites::key_of(name.as_str()) == site;
        let mut works = {
            let mut completed = self.completed.lock().unwrap();
            completed.expire(super::window_start(now));
            if completed.reached(network, host) {
                return false;
            }
            completed.hosts.iter().any(|((net, name), sample)| {
                net == network && sample.through != 0 && sample.state != "failed" && of_site(name)
            })
        };
        // Once a sibling has answered, only an exact host match can
        // change the verdict. Avoid resolving more sites under the lock.
        for other in table.flows.lock().unwrap().values() {
            if other.id == entry.id || !other.received() || other.network_arc() != Some(network) {
                continue;
            }
            let Some((name, _)) = other.domain() else {
                continue;
            };
            if name == host {
                return false;
            }
            if !works {
                works = of_site(name);
            }
        }
        works
    }

    pub fn report(
        &self,
        table: &FlowTable,
        report: &mut InsightServices,
        name: impl Fn(&str) -> Option<String>,
    ) {
        let Some(network) = &report.network else {
            return;
        };
        let mut hosts = HashMap::<DomainName, Sample>::new();
        let window = report.since_ms..=report.until_ms;
        let mut add = |host: &DomainName, sample: Sample| {
            if window.contains(&sample.at) {
                hosts
                    .entry(host.clone())
                    .and_modify(|old| old.merge(sample))
                    .or_insert(sample);
            }
        };
        {
            let mut completed = self.completed.lock().unwrap();
            completed.expire(report.since_ms);
            report.activity_truncated = completed
                .omitted
                .get(network)
                .copied()
                .max(completed.older_omission)
                .is_some_and(|at| window.contains(&at));
            for ((net, host), sample) in &completed.hosts {
                if net.as_ref() == network {
                    add(host, *sample);
                }
            }
        }
        for p in self.pending.lock().unwrap().values() {
            if p.network.as_ref() == network
                && let Some(host) = &p.host
            {
                add(host, p.sample);
            }
        }
        for entry in table.select(|e| {
            e.network_arc().is_some_and(|n| n.as_ref() == network) && e.domain().is_some()
        }) {
            if let Some((host, mut sample)) = entry.host_sample(report.until_ms) {
                sample.timing = VisitTiming::from_flow(entry.timing.snapshot().as_ref());
                // Failure is conclusive only after the attempt has ended.
                sample.timing.failed_stage = None;
                add(host, sample);
            }
        }
        let mut ranked: Vec<_> = hosts.into_iter().collect();
        ranked.sort_unstable_by_key(|(_, s)| Reverse(s.rank()));
        let mut budget = PAGE_BYTES;
        for (host, sample) in ranked {
            let domain = host.as_str();
            let Some(root) = rivulet_route::registrable_domain(domain) else {
                continue;
            };
            let site_name = if is_home(domain, root) {
                name(root)
            } else {
                None
            };
            // DNS names are validated ASCII. Reserve space for all JSON
            // keys, punctuation, the longest state and a 20-digit timestamp.
            // The cache accepts no JSON escapes in the display name.
            let cost = site_name.as_ref().map_or(0, |s| s.len() + 15)
                + 128
                + root.len()
                + domain.len()
                + sample.timing.json_budget();
            if report.activity.len() == PAGE || cost > budget {
                report.activity_truncated = true;
                break;
            }
            budget -= cost;
            report.activity.push(InsightActivity {
                registrable_domain: root.to_owned(),
                domain: domain.to_owned(),
                last_active_ms: sample.at,
                state: sample.state.into(),
                routing_ms: sample.timing.routing_ms,
                connect_ms: sample.timing.connect_ms,
                reused: sample.timing.reused,
                failure: sample.timing.failed_stage,
                site_name,
            });
        }
    }
}

fn candidate(entry: &FlowEntry) -> Option<(&Arc<String>, &DomainName, &str)> {
    let network = entry.network_arc()?;
    let host = &entry.domain()?.0;
    let site = crate::sites::key_of(host.as_str());
    (!is_home(host.as_str(), site)).then_some((network, host, site))
}

/// What has been reached on one network. A sole active receiver is
/// identified so it cannot testify for or against itself. None means a
/// completed visit or more than one receiver.
#[derive(Default)]
struct Reached {
    hosts: HashMap<DomainName, Option<u64>>,
    sites: HashMap<String, Option<u64>>,
}

impl Reached {
    fn note(&mut self, host: &DomainName, flow: Option<u64>, works: bool) {
        self.hosts
            .entry(host.clone())
            .and_modify(|id| *id = None)
            .or_insert(flow);
        if works {
            let site = crate::sites::key_of(host.as_str());
            if let Some(id) = self.sites.get_mut(site) {
                *id = None;
            } else {
                self.sites.insert(site.to_owned(), flow);
            }
        }
    }
}

pub(crate) struct Batch<'a> {
    index: &'a Index,
    active: &'a [Arc<FlowEntry>],
    now: u64,
    reached: Option<HashMap<Arc<String>, Reached>>,
    #[cfg(test)]
    visits: (usize, usize),
}

impl Batch<'_> {
    fn collect(
        &mut self,
        network: &Arc<String>,
        host: &DomainName,
    ) -> Option<HashMap<Arc<String>, Reached>> {
        let mut reached = HashMap::<_, Reached>::new();
        // Copy only successful hosts. Site lookups need neither table lock.
        let mut history = Vec::new();
        {
            let mut completed = self.index.completed.lock().unwrap();
            completed.expire(super::window_start(self.now));
            // Avoid building either table if this host alone settles it.
            if completed.reached(network, host) {
                return None;
            }
            for ((net, host), sample) in &completed.hosts {
                #[cfg(test)]
                {
                    self.visits.0 += 1;
                }
                if sample.through != 0 {
                    history.push((net.clone(), host.clone(), sample.state != "failed"));
                }
            }
        }
        for (net, host, works) in history {
            reached.entry(net).or_default().note(&host, None, works);
        }
        for entry in self.active {
            #[cfg(test)]
            {
                self.visits.1 += 1;
            }
            if entry.received()
                && let (Some(net), Some((host, _))) = (entry.network_arc(), entry.domain())
            {
                reached
                    .entry(net.clone())
                    .or_default()
                    .note(host, Some(entry.id), true);
            }
        }
        Some(reached)
    }

    pub fn is_aside(&mut self, entry: &FlowEntry) -> bool {
        let Some((network, host, site)) = candidate(entry) else {
            return false;
        };
        if self.reached.is_none() {
            self.reached = self.collect(network, host);
        }
        let Some(net) = self.reached.as_ref().and_then(|r| r.get(network)) else {
            return false;
        };
        let other = |id: &Option<u64>| *id != Some(entry.id);
        !net.hosts.get(host).is_some_and(other) && net.sites.get(site).is_some_and(other)
    }
}

/// Whether `host` is what a person opens of `site`: the site's own name, or
/// `www.` before it.
fn is_home(host: &str, site: &str) -> bool {
    host == site || host.strip_prefix("www.") == Some(site)
}

impl FlowEntry {
    /// Whether anything came back.
    pub(crate) fn received(&self) -> bool {
        self.traffic.down.load(Ordering::Relaxed) > 0
    }
    fn host_sample(&self, now: u64) -> Option<(&DomainName, Sample)> {
        let (host, source) = self.domain()?;
        // A reverse mapping can be the last of several names on a shared IP.
        if *source == DomainSource::Reverse
            || self.multi_peer.load(Ordering::Relaxed)
            || self.by_kernel()
        {
            return None;
        }
        let state = match self.state() {
            FlowState::Connecting => "connecting",
            FlowState::Established => "active",
            _ => return None,
        };
        let meter = self.meter.lock().unwrap();
        let bytes = self.traffic.load();
        if self.network == Network::Udp && bytes.is_zero() {
            return None;
        }
        let mut pulses = meter.pulses;
        pulses.observe(delta(bytes, meter.sampled));
        // Same wrapping clock as transfer sampling. A normal idle close must
        // not bring the host back to the top.
        let elapsed = self.activity.ms(tokio::time::Instant::now()).max(1);
        let at = [Dir::Up, Dir::Down]
            .into_iter()
            .filter_map(|dir| self.moves.last(dir))
            .map(|last| (elapsed as u32).wrapping_sub(last))
            .min()
            .map_or(self.observed_ms, |age| {
                self.observed_ms
                    .saturating_add(elapsed.saturating_sub(u64::from(age)))
                    .min(now)
            });
        Some((
            host,
            Sample {
                at,
                id: self.id,
                state,
                pulses,
                timing: VisitTiming::default(),
                through: 0,
            },
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: u64) -> Arc<FlowEntry> {
        let mut entry = crate::flows::tests::entry(id);
        Arc::get_mut(&mut entry).unwrap().observed_ms = 100;
        entry
    }

    fn named(table: &FlowTable, id: u64, host: &str, received: bool) -> Arc<FlowEntry> {
        let e = entry(id);
        e.learn_domain(DomainName::new(host).unwrap(), DomainSource::Request);
        e.traffic.down.store(u64::from(received), Ordering::Relaxed);
        table.insert(e.clone());
        e
    }

    #[test]
    fn simultaneous_timeouts_share_one_pass_over_hosts_and_receivers() {
        let index = Index::default();
        let table = FlowTable::default();
        let wifi = Arc::new("wifi".to_owned());
        table.set_network(Some(wifi.clone()));
        let home = named(&table, 0, "www.example.org", true);
        for id in 1..256 {
            named(&table, id, &format!("h{id}.example.org"), id % 8 == 0);
        }
        for id in 1..=64 {
            let host = DomainName::new(&format!("old{id}.example.org")).unwrap();
            index.rejected(id, &wifi, &(host, DomainSource::Request), 100);
        }
        let active = table.all();
        for timeouts in [0, 1, 32, 255] {
            let mut batch = index.batch(&active, 101);
            assert!(!batch.is_aside(&home));
            for flow in active.iter().skip(1).take(timeouts) {
                assert!(batch.is_aside(flow), "ignore its own replies");
                assert!(index.is_aside(&table, flow, 101));
            }
            let expected = if timeouts == 0 { (0, 0) } else { (64, 256) };
            assert_eq!(batch.visits, expected);
        }
    }

    #[test]
    fn batched_and_individual_evidence_agree_across_changes() {
        let index = Index::default();
        let table = FlowTable::default();
        table.set_network(Some(Arc::new("wifi".to_owned())));
        let failed = named(&table, 1, "img.example.org", true);
        let other = entry(2);
        other.traffic.down.store(1, Ordering::Relaxed);
        table.insert(other.clone());
        table.set_network(Some(Arc::new("cell".to_owned())));
        let cellular = named(&table, 3, "img.example.org", true);
        let check = |now, aside| {
            let active = table.all();
            let mut batch = index.batch(&active, now);
            for flow in &active {
                assert_eq!(batch.is_aside(flow), index.is_aside(&table, flow, now));
            }
            assert_eq!(batch.is_aside(&failed), aside);
            assert!(!batch.is_aside(&cellular));
        };
        check(100, false);
        other.learn_domain(
            DomainName::new("api.example.org").unwrap(),
            DomainSource::Request,
        );
        check(101, true);
        table.set_network(Some(Arc::new("wifi".to_owned())));
        let same = named(&table, 4, "img.example.org", true);
        check(102, false);
        table.remove(same.id);
        check(103, true);
        table.remove(other.id);
        index.closed(&other, None, 104);
        check(104, true);
        index.closed(&same, None, 105);
        check(105, false);
        let active = table.all();
        let mut batch = index.batch(&active, 105);
        assert!(!batch.is_aside(&failed));
        assert_eq!(batch.visits, (0, 0));
        // A later failure does not erase that this host was reached, but
        // it stops the host vouching for another one on this site.
        {
            let mut completed = index.completed.lock().unwrap();
            for sample in completed.hosts.values_mut() {
                sample.state = "failed";
            }
        }
        let new = named(&table, 5, "new.example.org", false);
        table.remove(failed.id);
        check(106, false);
        assert!(!index.batch(&table.all(), 106).is_aside(&new));
        named(&table, 6, "www.example.org", true);
        check(107, false);
        check(
            crate::insight::SLOT_MS * crate::insight::WINDOW_SLOTS as u64,
            true,
        );
    }

    #[test]
    fn unfinished_routing_is_scoped_to_the_admission() {
        let index = Index::default();
        let network = Arc::new("wifi".to_owned());
        let guard = index.routing(1, Some(&network), None, 100);
        let name = DomainName::new("app.t3.codes").unwrap();
        index.sniffed(1, &name, 101);
        let mut report: InsightServices = serde_json::from_value(serde_json::json!({
            "network":"wifi", "rows":[], "since_ms":0, "until_ms":110,
            "reference_hour":0,"reference_weekend":false
        }))
        .unwrap();
        let flows = FlowTable::default();
        index.report(&flows, &mut report, |_| None);
        assert_eq!(report.activity[0].state, "routing");
        assert_eq!(report.activity[0].domain, "app.t3.codes");
        assert_eq!(flows.len(), 0);
        drop(guard);
        assert!(index.pending.lock().unwrap().is_empty());
    }

    #[test]
    fn long_hosts_share_a_bounded_response() {
        let index = Index::default();
        let network = Arc::new("wifi".to_owned());
        for i in 0..PAGE {
            let label = "x".repeat(60);
            let host = DomainName::new(&format!("{label}.{label}.{label}.{i}{label}.com")).unwrap();
            index.rejected(i as u64, &network, &(host, DomainSource::Request), 100);
        }
        let mut report: InsightServices = serde_json::from_value(serde_json::json!({
            "network":"wifi", "rows":[], "since_ms":0, "until_ms":2000,
            "reference_hour":0,"reference_weekend":false
        }))
        .unwrap();
        index.report(&FlowTable::default(), &mut report, |_| None);
        assert!(report.activity_truncated && report.activity.len() < PAGE);
        assert!(serde_json::to_vec(&report.activity).unwrap().len() <= PAGE_BYTES);
    }

    #[test]
    fn homepage_names_share_the_activity_budget_and_only_apply_to_home_hosts() {
        let index = Index::default();
        let network = Arc::new("wifi".to_owned());
        for i in 0..PAGE {
            let host = DomainName::new(&format!("{}-{i}.org", "x".repeat(50))).unwrap();
            index.rejected(i as u64, &network, &(host, DomainSource::Request), 100);
        }
        for name in ["www.google.com", "www.t3.codes", "mail.example.org"] {
            index.rejected(
                999,
                &network,
                &(DomainName::new(name).unwrap(), DomainSource::Request),
                200,
            );
        }
        let mut report: InsightServices = serde_json::from_value(serde_json::json!({
            "network":"wifi", "rows":[], "since_ms":0, "until_ms":2000,
            "reference_hour":0,"reference_weekend":false
        }))
        .unwrap();
        index.report(&FlowTable::default(), &mut report, |root| {
            assert_ne!(root, "example.org");
            Some("例".repeat(42))
        });
        assert!(report.activity_truncated && report.activity.len() < PAGE);
        for visit in &report.activity {
            assert_eq!(
                visit.site_name.is_some(),
                visit.domain != "mail.example.org"
            );
        }
        assert!(serde_json::to_vec(&report.activity).unwrap().len() <= PAGE_BYTES);
    }

    #[test]
    fn evictions_are_reported_even_when_a_network_has_less_than_a_page_left() {
        let index = Index::default();
        let a = Arc::new("wifi".to_owned());
        let b = Arc::new("mobile".to_owned());
        for i in 0..=RETAIN {
            let name = DomainName::new(&format!("h{i}.example.org")).unwrap();
            index.rejected(
                i as u64,
                if i == 0 { &a } else { &b },
                &(name, DomainSource::Request),
                i as u64 + 1,
            );
        }
        let mut report: InsightServices = serde_json::from_value(serde_json::json!({
            "network":"wifi", "rows":[], "since_ms":0, "until_ms":2000,
            "reference_hour":0,"reference_weekend":false
        }))
        .unwrap();
        index.report(&FlowTable::default(), &mut report, |_| None);
        assert!(report.activity.is_empty() && report.activity_truncated);
        report.since_ms = 2;
        index.report(&FlowTable::default(), &mut report, |_| None);
        assert!(!report.activity_truncated);
        assert!(index.completed.lock().unwrap().hosts.len() <= RETAIN);
    }
}
