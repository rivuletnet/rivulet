//! Conclusions about networks kept across visits: that direct IPv6 is
//! unreachable, that direct QUIC is and that the network loses large packets,
//! each with the state of its shadow attempts, and the host of the network's
//! captive portal, per scope key ([`super::scope::Scope::key`]) in
//! `network-conclusions.json` in the state directory. A network not seen for
//! 90 days is dropped; that only bounds the file.
//!
//! Cellular conclusions are kept per carrier and access network, and
//! forgotten after [`CELLULAR_FORGET_MS`] without new evidence. Until the
//! way an access network is recognised is verified on devices, they stay
//! in memory ([`CELLULAR_PERSIST`]). A carrier whose conclusion holds at
//! two access networks or more, with none of its access networks
//! overturning it since, has it at the carrier's level
//! ([`Conclusions::ipv6_carrier`]).
//!
//! The file also names the scope the kernel was on with its conclusions in
//! effect: restored there after a restart, they continue the conclusions
//! announced before instead of starting again.
use rivulet_control::{StateProblem, StateStore::NetworkConclusions};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

/// The file in the state directory.
pub(crate) const FILE: &str = "network-conclusions.json";
/// Format of the file.
const VERSION: u32 = 1;
/// A network not seen for this long is dropped.
pub(crate) const FORGET_MS: u64 = 90 * 24 * 3_600_000;
/// Whether cellular conclusions are written to the file. Off until the access
/// networks are recognised as verified on devices; they are kept in memory
/// until then.
pub(crate) const CELLULAR_PERSIST: bool = false;
/// A cellular conclusion without new evidence for this long is forgotten:
/// people move, and access networks change.
pub(crate) const CELLULAR_FORGET_MS: u64 = 7 * 24 * 3_600_000;
/// Access networks of a carrier at which a conclusion must hold for the
/// carrier to have it.
pub(crate) const CARRIER_ACCESSES: usize = 2;

/// Whether `key` is a cellular scope's.
pub(crate) fn is_cellular(key: &str) -> bool {
    key.starts_with(super::scope::CELLULAR)
}

/// The carrier of a cellular scope's key.
fn carrier_of(key: &str) -> Option<&str> {
    key.strip_prefix(super::scope::CELLULAR)?.split('/').next()
}

/// What a kept conclusion says of its evidence.
trait Evidence {
    fn first_ms(&self) -> u64;
    fn last_ms(&self) -> u64;
}

/// The IPv6 facts of a network: a change resets the shadow attempts'
/// backoff.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Ipv6Facts {
    /// The network has a default IPv6 route.
    pub route: bool,
    /// The network's interface has a global IPv6 address.
    pub global_address: bool,
}

/// A network's conclusion that direct IPv6 is unreachable.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Ipv6Unreachable {
    /// When it was concluded (Unix milliseconds).
    pub first_evidence_ms: u64,
    /// When evidence last came.
    pub last_evidence_ms: u64,
    /// Supporting failures.
    pub evidence: u64,
    /// Shadow attempts that failed in a row.
    pub failures: u32,
    /// When the last shadow attempt ended.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_shadow_ms: Option<u64>,
    /// The network's IPv6 facts then.
    pub facts: Ipv6Facts,
    /// When the device was last on the network.
    pub seen_ms: u64,
}

/// A network's conclusion that direct QUIC is unreachable, or that it
/// loses large packets ([`MtuBlackhole`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct QuicUnreachable {
    /// When it was concluded (Unix milliseconds).
    pub first_evidence_ms: u64,
    /// When evidence last came.
    pub last_evidence_ms: u64,
    /// Supporting observations.
    pub evidence: u64,
    /// Shadow attempts that failed in a row.
    pub failures: u32,
    /// When the last shadow attempt ended.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_shadow_ms: Option<u64>,
    /// When the device was last on the network.
    pub seen_ms: u64,
}

/// A network's conclusion that it loses large packets: kept like QUIC's.
pub(crate) type MtuBlackhole = QuicUnreachable;

impl Evidence for Ipv6Unreachable {
    fn first_ms(&self) -> u64 {
        self.first_evidence_ms
    }
    fn last_ms(&self) -> u64 {
        self.last_evidence_ms
    }
}

impl Evidence for QuicUnreachable {
    fn first_ms(&self) -> u64 {
        self.first_evidence_ms
    }
    fn last_ms(&self) -> u64 {
        self.last_evidence_ms
    }
}

/// The captive portal a network had: its host goes direct from the moment
/// the device joins the network again.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct CaptivePortal {
    /// The login page's host: a name or an address.
    pub host: String,
    /// The login page last seen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub portal: Option<String>,
    /// When the device was last on the network with the portal in front
    /// of it.
    pub seen_ms: u64,
}

#[derive(Default, Serialize, Deserialize)]
struct Document {
    version: u32,
    #[serde(default)]
    ipv6_unreachable: BTreeMap<String, Ipv6Unreachable>,
    /// Added after version 1 without a change of version: older files
    /// have none, and older versions ignore it.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    quic_unreachable: BTreeMap<String, QuicUnreachable>,
    /// Added after version 1 like `quic_unreachable`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    mtu_blackhole: BTreeMap<String, MtuBlackhole>,
    /// Added after version 1 like `quic_unreachable`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    captive_portal: BTreeMap<String, CaptivePortal>,
    /// The scope the kernel was on, with its conclusions in effect. Added
    /// after version 1 like `quic_unreachable`.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    active: BTreeSet<String>,
}

/// Reports a failed write.
pub(crate) type Warn = Arc<dyn Fn(StateProblem) + Send + Sync>;

/// The conclusions of every network, in memory and in the file.
pub(crate) struct Conclusions {
    path: Option<PathBuf>,
    ipv6: Mutex<BTreeMap<String, Ipv6Unreachable>>,
    quic: Mutex<BTreeMap<String, QuicUnreachable>>,
    mtu: Mutex<BTreeMap<String, MtuBlackhole>>,
    captive: Mutex<BTreeMap<String, CaptivePortal>>,
    /// The scope whose conclusions are in effect.
    active: Mutex<BTreeSet<String>>,
    /// When a cellular conclusion was last overturned, per carrier and
    /// kind (`<carrier>/<kind>`).
    overturned: Mutex<BTreeMap<String, u64>>,
    /// Serializes writing the file.
    files: Mutex<()>,
    /// Where a failed write is reported, once the engine is up.
    pub warn: std::sync::OnceLock<Warn>,
}

impl std::fmt::Debug for Conclusions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Conclusions")
            .field("path", &self.path)
            .field("ipv6", &self.ipv6)
            .field("quic", &self.quic)
            .field("mtu", &self.mtu)
            .field("captive", &self.captive)
            .finish_non_exhaustive()
    }
}

impl Conclusions {
    /// The conclusions in `state_dir`, without those of networks unseen
    /// for 90 days before `now_ms`; a warning when the file is unreadable,
    /// which is then ignored.
    pub fn load(state_dir: &Path, now_ms: u64) -> (Self, Option<StateProblem>) {
        let path = state_dir.join(FILE);
        let (document, warning) = match std::fs::read(&path) {
            Ok(bytes) => match serde_json::from_slice::<Document>(&bytes) {
                Ok(document) if document.version == VERSION => (document, None),
                Ok(document) => (
                    Document::default(),
                    Some(StateProblem::unsupported_version(
                        NetworkConclusions,
                        document.version.into(),
                    )),
                ),
                Err(e) => (
                    Document::default(),
                    Some(StateProblem::unreadable(NetworkConclusions, e)),
                ),
            },
            Err(e) if e.kind() == io::ErrorKind::NotFound => (Document::default(), None),
            Err(e) => (
                Document::default(),
                Some(StateProblem::unreadable(NetworkConclusions, e)),
            ),
        };
        let conclusions = Conclusions {
            path: Some(path),
            ipv6: Mutex::new(document.ipv6_unreachable),
            quic: Mutex::new(document.quic_unreachable),
            mtu: Mutex::new(document.mtu_blackhole),
            captive: Mutex::new(document.captive_portal),
            active: Mutex::new(document.active),
            overturned: Mutex::default(),
            files: Mutex::new(()),
            warn: std::sync::OnceLock::new(),
        };
        conclusions.forget(now_ms);
        (conclusions, warning)
    }

    /// Conclusions kept only in memory.
    #[cfg(test)]
    pub fn in_memory() -> Self {
        Conclusions {
            path: None,
            ipv6: Mutex::new(BTreeMap::new()),
            quic: Mutex::new(BTreeMap::new()),
            mtu: Mutex::new(BTreeMap::new()),
            captive: Mutex::new(BTreeMap::new()),
            active: Mutex::default(),
            overturned: Mutex::default(),
            files: Mutex::new(()),
            warn: std::sync::OnceLock::new(),
        }
    }

    fn forget(&self, now_ms: u64) {
        fn kept<T: Evidence>(key: &str, c: &T, seen_ms: u64, now_ms: u64) -> bool {
            if is_cellular(key) {
                c.last_ms().saturating_add(CELLULAR_FORGET_MS) > now_ms
            } else {
                seen_ms.saturating_add(FORGET_MS) > now_ms
            }
        }
        self.ipv6
            .lock()
            .unwrap()
            .retain(|k, c| kept(k, c, c.seen_ms, now_ms));
        self.quic
            .lock()
            .unwrap()
            .retain(|k, c| kept(k, c, c.seen_ms, now_ms));
        self.mtu
            .lock()
            .unwrap()
            .retain(|k, c| kept(k, c, c.seen_ms, now_ms));
        self.captive
            .lock()
            .unwrap()
            .retain(|k, c| !is_cellular(k) && c.seen_ms.saturating_add(FORGET_MS) > now_ms);
    }

    /// Drops what files of before kept under the one identifier every
    /// cellular network had (`cellular`: whether an identifier is that),
    /// which mixed every carrier and place.
    pub fn drop_cellular_networks(&mut self, cellular: impl Fn(&str) -> bool) {
        let keep = |key: &String| !cellular(key);
        self.ipv6.get_mut().unwrap().retain(|k, _| keep(k));
        self.quic.get_mut().unwrap().retain(|k, _| keep(k));
        self.mtu.get_mut().unwrap().retain(|k, _| keep(k));
        self.captive.get_mut().unwrap().retain(|k, _| keep(k));
    }

    /// Whether the kernel was on `key` with its conclusions in effect.
    pub fn was_active(&self, key: &str) -> bool {
        self.active.lock().unwrap().contains(key)
    }

    /// Notes that the conclusions of `key` are in effect (`Some`), only
    /// those, or that none are (`None`).
    pub fn set_active(self: &Arc<Self>, key: Option<&str>) {
        let mut active = self.active.lock().unwrap();
        let changed = match key {
            Some(key) => {
                let changed = active.len() != 1 || !active.contains(key);
                active.clear();
                active.insert(key.to_owned());
                changed
            }
            None => {
                let changed = !active.is_empty();
                active.clear();
                changed
            }
        };
        drop(active);
        if changed {
            self.save_soon();
        }
    }

    /// The conclusion at the level of `carrier` in `map`: it holds at
    /// [`CARRIER_ACCESSES`] access networks or more, and none of them
    /// overturned it since the earliest. The latest of them.
    fn carrier_level<T: Evidence + Clone>(
        &self,
        map: &Mutex<BTreeMap<String, T>>,
        kind: &str,
        carrier: &str,
    ) -> Option<T> {
        let now_ms = crate::layers::now_ms();
        let held: Vec<T> = map
            .lock()
            .unwrap()
            .iter()
            .filter(|(k, c)| {
                carrier_of(k) == Some(carrier)
                    && c.last_ms().saturating_add(CELLULAR_FORGET_MS) > now_ms
            })
            .map(|(_, c)| c.clone())
            .collect();
        if held.len() < CARRIER_ACCESSES {
            return None;
        }
        let since = held.iter().map(Evidence::first_ms).min()?;
        let overturned = self
            .overturned
            .lock()
            .unwrap()
            .get(&format!("{carrier}/{kind}"))
            .copied();
        if overturned.is_some_and(|at| at >= since) {
            return None;
        }
        held.into_iter().max_by_key(Evidence::last_ms)
    }

    /// The IPv6 conclusion `carrier` has at its level, if any.
    pub fn ipv6_carrier(&self, carrier: &str) -> Option<Ipv6Unreachable> {
        self.carrier_level(&self.ipv6, "ipv6", carrier)
    }

    /// The QUIC conclusion `carrier` has at its level, if any.
    pub fn quic_carrier(&self, carrier: &str) -> Option<QuicUnreachable> {
        self.carrier_level(&self.quic, "quic", carrier)
    }

    /// Notes that a cellular conclusion of `kind` was overturned under
    /// `key`.
    fn overturned(&self, key: &str, kind: &str) {
        if let Some(carrier) = carrier_of(key) {
            self.overturned
                .lock()
                .unwrap()
                .insert(format!("{carrier}/{kind}"), crate::layers::now_ms());
        }
    }

    /// The conclusion of `network`, if it has one.
    pub fn ipv6(&self, network: &str) -> Option<Ipv6Unreachable> {
        self.ipv6.lock().unwrap().get(network).cloned()
    }

    /// Records the conclusion of `network`, or that it has none, and saves
    /// the file soon.
    pub fn set_ipv6(self: &Arc<Self>, network: &str, conclusion: Option<Ipv6Unreachable>) {
        let mut ipv6 = self.ipv6.lock().unwrap();
        let changed = match conclusion {
            Some(c) => ipv6.insert(network.to_owned(), c.clone()) != Some(c),
            None => ipv6.remove(network).is_some(),
        };
        drop(ipv6);
        if changed && !self.ipv6.lock().unwrap().contains_key(network) {
            self.overturned(network, "ipv6");
        }
        if changed {
            self.save_soon();
        }
    }

    /// The QUIC conclusion of `network`, if it has one.
    pub fn quic(&self, network: &str) -> Option<QuicUnreachable> {
        self.quic.lock().unwrap().get(network).cloned()
    }

    /// Records the QUIC conclusion of `network`, or that it has none, and
    /// saves the file soon.
    pub fn set_quic(self: &Arc<Self>, network: &str, conclusion: Option<QuicUnreachable>) {
        let mut quic = self.quic.lock().unwrap();
        let changed = match conclusion {
            Some(c) => quic.insert(network.to_owned(), c.clone()) != Some(c),
            None => quic.remove(network).is_some(),
        };
        drop(quic);
        if changed && !self.quic.lock().unwrap().contains_key(network) {
            self.overturned(network, "quic");
        }
        if changed {
            self.save_soon();
        }
    }

    /// The MTU black hole conclusion of `network`, if it has one.
    pub fn mtu(&self, network: &str) -> Option<MtuBlackhole> {
        self.mtu.lock().unwrap().get(network).cloned()
    }

    /// Records the MTU black hole conclusion of `network`, or that it has
    /// none, and saves the file soon.
    pub fn set_mtu(self: &Arc<Self>, network: &str, conclusion: Option<MtuBlackhole>) {
        let mut mtu = self.mtu.lock().unwrap();
        let changed = match conclusion {
            Some(c) => mtu.insert(network.to_owned(), c.clone()) != Some(c),
            None => mtu.remove(network).is_some(),
        };
        drop(mtu);
        if changed {
            self.save_soon();
        }
    }

    /// The captive portal `network` had, if any.
    pub fn captive(&self, network: &str) -> Option<CaptivePortal> {
        self.captive.lock().unwrap().get(network).cloned()
    }

    /// The kinds of conclusion each network has, for the insight queries.
    pub fn kinds(
        &self,
    ) -> std::collections::HashMap<String, Vec<rivulet_control::types::InsightNetworkConclusion>>
    {
        use rivulet_control::types::InsightNetworkConclusion as C;
        let mut out: std::collections::HashMap<String, Vec<C>> = Default::default();
        // Cellular scopes are not networks of their own.
        let mut add = |networks: Vec<String>, kind: C| {
            for n in networks.into_iter().filter(|n| !is_cellular(n)) {
                out.entry(n).or_default().push(kind);
            }
        };
        add(
            self.ipv6.lock().unwrap().keys().cloned().collect(),
            C::Ipv6Unreachable,
        );
        add(
            self.quic.lock().unwrap().keys().cloned().collect(),
            C::QuicUnreachable,
        );
        add(
            self.mtu.lock().unwrap().keys().cloned().collect(),
            C::MtuBlackhole,
        );
        add(
            self.captive.lock().unwrap().keys().cloned().collect(),
            C::CaptivePortal,
        );
        out
    }

    /// Records the captive portal of `network`, or forgets it, and saves
    /// the file soon.
    pub fn set_captive(self: &Arc<Self>, network: &str, portal: Option<CaptivePortal>) {
        let mut captive = self.captive.lock().unwrap();
        let changed = match portal {
            Some(c) => captive.insert(network.to_owned(), c.clone()) != Some(c),
            None => captive.remove(network).is_some(),
        };
        drop(captive);
        if changed {
            self.save_soon();
        }
    }

    /// Writes the file off the runtime's threads, with what is current
    /// when the write runs. Changes are rare: a conclusion, a shadow
    /// attempt, joining a network.
    fn save_soon(self: &Arc<Self>) {
        if self.path.is_none() {
            return;
        }
        let this = self.clone();
        let save = move || {
            if let Err(e) = this.save(crate::layers::now_ms())
                && let Some(warn) = this.warn.get()
            {
                warn(StateProblem::save_failed(NetworkConclusions, e));
            }
        };
        match tokio::runtime::Handle::try_current() {
            Ok(runtime) => drop(runtime.spawn_blocking(save)),
            Err(_) => save(),
        }
    }

    /// Writes the file now.
    pub fn save(&self, now_ms: u64) -> io::Result<()> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        let _files = self.files.lock().unwrap();
        self.forget(now_ms);
        fn saved<T: Clone>(map: &Mutex<BTreeMap<String, T>>) -> BTreeMap<String, T> {
            map.lock()
                .unwrap()
                .iter()
                .filter(|(k, _)| CELLULAR_PERSIST || !is_cellular(k))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect()
        }
        let document = Document {
            version: VERSION,
            ipv6_unreachable: saved(&self.ipv6),
            quic_unreachable: saved(&self.quic),
            mtu_blackhole: saved(&self.mtu),
            captive_portal: saved(&self.captive),
            active: self
                .active
                .lock()
                .unwrap()
                .iter()
                .filter(|k| CELLULAR_PERSIST || !is_cellular(k))
                .cloned()
                .collect(),
        };
        let bytes = serde_json::to_vec_pretty(&document).map_err(io::Error::other)?;
        crate::state::write_atomic(path, &bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conclusion(seen_ms: u64) -> Ipv6Unreachable {
        Ipv6Unreachable {
            first_evidence_ms: 1,
            last_evidence_ms: 2,
            evidence: 3,
            failures: 1,
            last_shadow_ms: Some(4),
            facts: Ipv6Facts {
                route: true,
                global_address: false,
            },
            seen_ms,
        }
    }

    const DAY: u64 = 24 * 3_600_000;

    #[test]
    fn conclusions_are_kept_until_the_network_is_forgotten() {
        let dir = tempfile::tempdir().unwrap();
        // Saving forgets by the clock, so the times are real ones.
        let now = crate::layers::now_ms();
        let (c, warning) = Conclusions::load(dir.path(), now);
        let c = Arc::new(c);
        assert!(warning.is_none());
        c.set_ipv6("home", Some(conclusion(now)));
        c.set_ipv6("cafe", Some(conclusion(now - 80 * DAY)));
        c.save(now).unwrap();
        let (again, _) = Conclusions::load(dir.path(), now);
        assert_eq!(again.ipv6("home"), Some(conclusion(now)));
        assert!(again.ipv6("cafe").is_some());
        // Ninety days after the café was last seen, it is gone.
        let later = Arc::new(Conclusions::load(dir.path(), now + 10 * DAY).0);
        assert!(later.ipv6("cafe").is_none());
        assert!(later.ipv6("home").is_some());
        // Clearing removes it from the file too.
        later.set_ipv6("home", None);
        later.save(now + 10 * DAY).unwrap();
        assert!(Conclusions::load(dir.path(), now).0.ipv6("home").is_none());
    }

    #[test]
    fn quic_conclusions_share_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let now = crate::layers::now_ms();
        let quic = |seen_ms| QuicUnreachable {
            first_evidence_ms: 1,
            last_evidence_ms: 2,
            evidence: 3,
            failures: 2,
            last_shadow_ms: None,
            seen_ms,
        };
        // A file of before has no QUIC table.
        std::fs::write(
            dir.path().join(FILE),
            br#"{"version":1,"ipv6_unreachable":{}}"#,
        )
        .unwrap();
        let (c, warning) = Conclusions::load(dir.path(), now);
        assert!(warning.is_none());
        let c = Arc::new(c);
        c.set_quic("home", Some(quic(now)));
        c.set_quic("cafe", Some(quic(now - 80 * DAY)));
        c.set_ipv6("home", Some(conclusion(now)));
        c.save(now).unwrap();
        let again = Arc::new(Conclusions::load(dir.path(), now + 10 * DAY).0);
        assert_eq!(again.quic("home"), Some(quic(now)));
        assert!(again.quic("cafe").is_none());
        assert!(again.ipv6("home").is_some());
        again.set_quic("home", None);
        again.save(now).unwrap();
        let last = Conclusions::load(dir.path(), now).0;
        assert!(last.quic("home").is_none());
        assert!(last.ipv6("home").is_some());
    }

    #[test]
    fn mtu_conclusions_share_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let now = crate::layers::now_ms();
        let mtu = |seen_ms| MtuBlackhole {
            first_evidence_ms: 1,
            last_evidence_ms: 2,
            evidence: 2,
            failures: 1,
            last_shadow_ms: Some(3),
            seen_ms,
        };
        // A file of before has no MTU table.
        std::fs::write(
            dir.path().join(FILE),
            br#"{"version":1,"ipv6_unreachable":{},"quic_unreachable":{}}"#,
        )
        .unwrap();
        let (c, warning) = Conclusions::load(dir.path(), now);
        assert!(warning.is_none());
        let c = Arc::new(c);
        c.set_mtu("home", Some(mtu(now)));
        c.set_mtu("cafe", Some(mtu(now - 80 * DAY)));
        c.save(now).unwrap();
        let text = std::fs::read_to_string(dir.path().join(FILE)).unwrap();
        assert!(text.contains("mtu_blackhole") && !text.contains("quic_unreachable"));
        let again = Arc::new(Conclusions::load(dir.path(), now + 10 * DAY).0);
        assert_eq!(again.mtu("home"), Some(mtu(now)));
        assert!(again.mtu("cafe").is_none());
        again.set_mtu("home", None);
        again.save(now).unwrap();
        assert!(Conclusions::load(dir.path(), now).0.mtu("home").is_none());
    }

    #[test]
    fn captive_portals_share_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let now = crate::layers::now_ms();
        let portal = |seen_ms| CaptivePortal {
            host: "wifi.example".into(),
            portal: Some("http://wifi.example/login?mac=1".into()),
            seen_ms,
        };
        let (c, _) = Conclusions::load(dir.path(), now);
        let c = Arc::new(c);
        c.set_captive("hotel", Some(portal(now)));
        c.set_captive("airport", Some(portal(now - 80 * DAY)));
        c.save(now).unwrap();
        let again = Arc::new(Conclusions::load(dir.path(), now + 10 * DAY).0);
        assert_eq!(again.captive("hotel"), Some(portal(now)));
        assert!(again.captive("airport").is_none());
        again.set_captive("hotel", None);
        again.save(now).unwrap();
        let text = std::fs::read_to_string(dir.path().join(FILE)).unwrap();
        assert!(!text.contains("captive_portal"), "{text}");
    }

    #[test]
    fn what_all_cellular_networks_shared_is_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let now = crate::layers::now_ms();
        let (c, _) = Conclusions::load(dir.path(), now);
        let c = Arc::new(c);
        let mtu = MtuBlackhole {
            first_evidence_ms: 1,
            last_evidence_ms: 2,
            evidence: 2,
            failures: 1,
            last_shadow_ms: None,
            seen_ms: now,
        };
        let portal = CaptivePortal {
            host: "portal.example".into(),
            portal: None,
            seen_ms: now,
        };
        for network in ["cellular-id", "home"] {
            c.set_ipv6(network, Some(conclusion(now)));
            c.set_mtu(network, Some(mtu.clone()));
            c.set_captive(network, Some(portal.clone()));
        }
        c.save(now).unwrap();
        let mut again = Conclusions::load(dir.path(), now).0;
        again.drop_cellular_networks(|id| id == "cellular-id");
        assert!(again.ipv6("cellular-id").is_none());
        assert!(again.mtu("cellular-id").is_none());
        assert!(again.captive("cellular-id").is_none());
        assert!(again.ipv6("home").is_some());
        assert!(again.mtu("home").is_some());
        assert!(again.captive("home").is_some());
    }

    #[test]
    fn an_unreadable_file_is_ignored_with_a_warning() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(FILE), b"{").unwrap();
        let (c, warning) = Conclusions::load(dir.path(), 0);
        let warning = warning.unwrap();
        assert_eq!(
            warning.problem,
            rivulet_control::StateProblemKind::Unreadable
        );
        assert_eq!(warning.store, NetworkConclusions);
        assert!(c.ipv6("home").is_none());
        std::fs::write(
            dir.path().join(FILE),
            br#"{"version":99,"ipv6_unreachable":{}}"#,
        )
        .unwrap();
        assert_eq!(
            Conclusions::load(dir.path(), 0).1.unwrap().version,
            Some(99)
        );
    }
}
