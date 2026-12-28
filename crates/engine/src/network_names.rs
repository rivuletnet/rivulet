//! Display names of networks: the name the user gave a network, else its
//! Wi-Fi name, else its kind and gateway. Kept per network identifier in
//! `network-names.json` in the state directory, with the last Wi-Fi name read
//! or reported, the kind and the gateway, so a network keeps its name when
//! nothing reads its Wi-Fi name (macOS without the app) and past networks
//! have names too. A network without a name the user gave is dropped 90 days
//! after the last visit; that only bounds the file. None of it enters the
//! identifier.
use rivulet_control::{
    StateProblem, StateStore,
    types::{NetworkIdentity, NetworkKind, NetworkNameSource},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

/// The file in the state directory.
pub(crate) const FILE: &str = "network-names.json";
/// Format of the file.
const VERSION: u32 = 1;
/// The longest name the user may give, in characters.
pub(crate) const MAX_NAME_CHARS: usize = 64;

/// What is kept of a network.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Record {
    kind: NetworkKind,
    /// The name derived from the kind and the gateway.
    derived: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    gateway: Option<String>,
    /// The name the user gave it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    /// The last Wi-Fi name read or reported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    wifi_name: Option<String>,
    /// It was identified by name servers of one family after those of the
    /// other were waited for: it has none.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    whole: bool,
    /// When the device was last on it (Unix milliseconds).
    seen_ms: u64,
}

impl Record {
    fn identity(&self, id: &str) -> NetworkIdentity {
        let (name, name_source) = match (&self.name, &self.wifi_name) {
            (Some(name), _) => (name.clone(), NetworkNameSource::User),
            (None, Some(wifi)) => (wifi.clone(), NetworkNameSource::Wifi),
            (None, None) => (self.derived.clone(), NetworkNameSource::Derived),
        };
        NetworkIdentity {
            id: id.to_owned(),
            kind: self.kind,
            name,
            name_source,
            wifi_name: self.wifi_name.clone(),
            gateway: self.gateway.clone(),
        }
    }
}

#[derive(Default, Serialize, Deserialize)]
struct Document {
    version: u32,
    #[serde(default)]
    networks: BTreeMap<String, Record>,
}

/// Why a name was refused.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum NameError {
    /// No network has the identifier.
    Unknown,
    /// Longer than [`MAX_NAME_CHARS`], or with control characters.
    Invalid(String),
}

/// The names of every network, in memory and in the file.
pub(crate) struct NetworkNames {
    path: Option<PathBuf>,
    networks: Mutex<BTreeMap<String, Record>>,
    /// Serializes writes with surrendering the file to the next kernel.
    retired: Mutex<bool>,
    /// Where a failed write is reported, once the engine is up.
    pub warn: std::sync::OnceLock<crate::conclusions::Warn>,
}

impl std::fmt::Debug for NetworkNames {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NetworkNames")
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

/// A user's name as kept: trimmed, `None` when empty.
pub(crate) fn clean_name(name: Option<&str>) -> Result<Option<String>, NameError> {
    let Some(name) = name.map(str::trim).filter(|n| !n.is_empty()) else {
        return Ok(None);
    };
    if name.chars().count() > MAX_NAME_CHARS {
        return Err(NameError::Invalid(format!(
            "a network name has at most {MAX_NAME_CHARS} characters"
        )));
    }
    if name.chars().any(char::is_control) {
        return Err(NameError::Invalid(
            "a network name has no control characters".into(),
        ));
    }
    Ok(Some(name.to_owned()))
}

impl NetworkNames {
    /// The names in `state_dir`, without networks unnamed and unseen for
    /// 90 days before `now_ms`; a warning when the file is unreadable,
    /// which is then ignored.
    pub fn load(state_dir: &Path, now_ms: u64) -> (Self, Option<StateProblem>) {
        let path = state_dir.join(FILE);
        let (document, warning) = match std::fs::read(&path) {
            Ok(bytes) => match serde_json::from_slice::<Document>(&bytes) {
                Ok(document) if document.version == VERSION => (document, None),
                Ok(document) => (
                    Document::default(),
                    Some(StateProblem::unsupported_version(
                        StateStore::NetworkNames,
                        document.version.into(),
                    )),
                ),
                Err(e) => (
                    Document::default(),
                    Some(StateProblem::unreadable(StateStore::NetworkNames, e)),
                ),
            },
            Err(e) if e.kind() == io::ErrorKind::NotFound => (Document::default(), None),
            Err(e) => (
                Document::default(),
                Some(StateProblem::unreadable(StateStore::NetworkNames, e)),
            ),
        };
        let names = NetworkNames {
            path: Some(path),
            networks: Mutex::new(document.networks),
            retired: Mutex::new(false),
            warn: std::sync::OnceLock::new(),
        };
        names.forget(now_ms);
        (names, warning)
    }

    /// Names kept only in memory.
    #[cfg(test)]
    pub fn in_memory() -> Self {
        NetworkNames {
            path: None,
            networks: Mutex::default(),
            retired: Mutex::new(false),
            warn: std::sync::OnceLock::new(),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, Record>> {
        self.networks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn forget(&self, now_ms: u64) {
        self.lock().retain(|_, r| {
            r.name.is_some() || r.seen_ms.saturating_add(crate::conclusions::FORGET_MS) > now_ms
        });
    }

    /// The device is on `network` (as identified, its Wi-Fi name the one
    /// the platform gave or the daemon read, if any) at `now_ms`; `derived`
    /// is its name from the kind and the gateway. Remembers it and gives it
    /// its display name. `whole`: its name servers were waited for.
    pub fn visit(
        self: &Arc<Self>,
        network: &NetworkIdentity,
        derived: String,
        now_ms: u64,
        whole: bool,
    ) -> NetworkIdentity {
        let mut networks = self.lock();
        let record = networks
            .entry(network.id.clone())
            .or_insert_with(|| Record {
                kind: network.kind,
                derived: derived.clone(),
                gateway: None,
                name: None,
                wifi_name: None,
                whole: false,
                seen_ms: now_ms,
            });
        record.kind = network.kind;
        record.derived = derived;
        record.gateway.clone_from(&network.gateway);
        record.seen_ms = now_ms;
        record.whole |= whole;
        if network.wifi_name.is_some() {
            record.wifi_name.clone_from(&network.wifi_name);
        }
        let identity = record.identity(&network.id);
        drop(networks);
        self.save_soon();
        identity
    }

    /// Whether network `id` is known to have name servers of one family.
    pub fn is_whole(&self, id: &str) -> bool {
        self.lock().get(id).is_some_and(|r| r.whole)
    }

    /// What kind of network `id` is, if remembered.
    pub fn kind(&self, id: &str) -> Option<NetworkKind> {
        self.lock().get(id).map(|r| r.kind)
    }

    /// The identifier of cellular data, if the device was on it: every
    /// cellular network is one.
    pub fn cellular(&self) -> Option<String> {
        self.lock()
            .iter()
            .find(|(_, r)| r.kind == NetworkKind::Cellular)
            .map(|(id, _)| id.clone())
    }

    /// Every remembered network, the most recently seen first.
    pub fn list(&self) -> Vec<NetworkIdentity> {
        let networks = self.lock();
        let mut records: Vec<_> = networks.iter().collect();
        records.sort_by(|a, b| b.1.seen_ms.cmp(&a.1.seen_ms).then_with(|| a.0.cmp(b.0)));
        records.into_iter().map(|(id, r)| r.identity(id)).collect()
    }

    /// Names network `id` (`None`: drops the name). Answers with it and
    /// whether it changed as given (`network_named`).
    pub fn set_name(
        self: &Arc<Self>,
        id: &str,
        name: Option<&str>,
    ) -> Result<(NetworkIdentity, bool), NameError> {
        let name = clean_name(name)?;
        self.change(id, |r| r.name = name)
    }

    /// Remembers network `id`'s Wi-Fi name (`None`: forgets it). Answers
    /// with it and whether it changed as given.
    pub fn set_wifi_name(
        self: &Arc<Self>,
        id: &str,
        wifi_name: Option<String>,
    ) -> Result<(NetworkIdentity, bool), NameError> {
        let wifi_name = wifi_name.filter(|n| !n.is_empty());
        self.change(id, |r| r.wifi_name = wifi_name)
    }

    fn change(
        self: &Arc<Self>,
        id: &str,
        edit: impl FnOnce(&mut Record),
    ) -> Result<(NetworkIdentity, bool), NameError> {
        let mut networks = self.lock();
        let record = networks.get_mut(id).ok_or(NameError::Unknown)?;
        let before = record.clone();
        edit(record);
        let identity = record.identity(id);
        let changed = *record != before;
        let renamed = changed && identity != before.identity(id);
        drop(networks);
        if changed {
            self.save_soon();
        }
        Ok((identity, renamed))
    }

    /// Writes the file off the runtime's threads, with what is current
    /// when the write runs. Changes are rare: joining a network, a name.
    fn save_soon(self: &Arc<Self>) {
        if self.path.is_none() {
            return;
        }
        let this = self.clone();
        let save = move || {
            if let Err(e) = this.save(crate::layers::now_ms())
                && let Some(warn) = this.warn.get()
            {
                warn(StateProblem::save_failed(StateStore::NetworkNames, e));
            }
        };
        match tokio::runtime::Handle::try_current() {
            Ok(runtime) => drop(runtime.spawn_blocking(save)),
            Err(_) => save(),
        }
    }

    /// A draining kernel can still observe a change of network. Leave
    /// the file to its successor, including for saves already queued.
    pub fn retire(&self, on: bool) {
        *self
            .retired
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = on;
    }

    /// Writes the file now.
    pub fn save(&self, now_ms: u64) -> io::Result<()> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        let retired = self
            .retired
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if *retired {
            return Ok(());
        }
        self.forget(now_ms);
        let document = Document {
            version: VERSION,
            networks: self.lock().clone(),
        };
        let bytes = serde_json::to_vec_pretty(&document).map_err(io::Error::other)?;
        crate::state::write_atomic(path, &bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conclusions::FORGET_MS;

    fn home(wifi_name: Option<&str>) -> NetworkIdentity {
        NetworkIdentity {
            id: "0123456789abcdef".into(),
            kind: NetworkKind::Wifi,
            name: "Wi-Fi · 192.168.1.1".into(),
            name_source: NetworkNameSource::Derived,
            wifi_name: wifi_name.map(str::to_owned),
            gateway: Some("192.168.1.1".into()),
        }
    }

    fn derived() -> String {
        "Wi-Fi · 192.168.1.1".into()
    }

    #[test]
    fn names_come_from_the_user_then_the_wifi_name_then_the_kind() {
        let names = Arc::new(NetworkNames::in_memory());
        let id = home(None).id;
        let seen = names.visit(&home(None), derived(), 1, false);
        assert_eq!(seen.name, "Wi-Fi · 192.168.1.1");
        assert_eq!(seen.name_source, NetworkNameSource::Derived);

        let (named, changed) = names.set_wifi_name(&id, Some("home-5g".into())).unwrap();
        assert!(changed);
        assert_eq!(
            (named.name.as_str(), named.name_source),
            ("home-5g", NetworkNameSource::Wifi)
        );
        assert_eq!(named.wifi_name.as_deref(), Some("home-5g"));
        assert!(
            !names.set_wifi_name(&id, Some("home-5g".into())).unwrap().1,
            "the same"
        );

        let (named, changed) = names.set_name(&id, Some("  家里 ")).unwrap();
        assert!(changed);
        assert_eq!(
            (named.name.as_str(), named.name_source),
            ("家里", NetworkNameSource::User)
        );
        assert_eq!(named.wifi_name.as_deref(), Some("home-5g"), "still known");
        // Another Wi-Fi name keeps the user's name.
        let (named, changed) = names.set_wifi_name(&id, Some("home-2g".into())).unwrap();
        assert!(changed, "the network as given changed");
        assert_eq!(named.name, "家里");

        // A later visit without a Wi-Fi name keeps the one remembered.
        let again = names.visit(&home(None), derived(), 2, false);
        assert_eq!(again.name, "家里");
        assert_eq!(again.wifi_name.as_deref(), Some("home-2g"));

        let (cleared, changed) = names.set_name(&id, Some("")).unwrap();
        assert!(changed);
        assert_eq!(cleared.name, "home-2g");
        let (cleared, _) = names.set_wifi_name(&id, None).unwrap();
        assert_eq!(cleared.name_source, NetworkNameSource::Derived);
        assert_eq!(cleared.name, "Wi-Fi · 192.168.1.1");

        // A Wi-Fi name the platform gives replaces the remembered one.
        let ios = names.visit(&home(Some("Home")), derived(), 3, false);
        assert_eq!(ios.name, "Home");
    }

    #[test]
    fn names_are_checked() {
        let names = Arc::new(NetworkNames::in_memory());
        assert_eq!(
            names.set_name("nope", Some("a")).unwrap_err(),
            NameError::Unknown
        );
        names.visit(&home(None), derived(), 1, false);
        let id = home(None).id;
        let long = "网".repeat(MAX_NAME_CHARS + 1);
        assert!(matches!(
            names.set_name(&id, Some(&long)),
            Err(NameError::Invalid(_))
        ));
        assert!(matches!(
            names.set_name(&id, Some("a\nb")),
            Err(NameError::Invalid(_))
        ));
        assert!(
            names
                .set_name(&id, Some(&"网".repeat(MAX_NAME_CHARS)))
                .is_ok()
        );
    }

    #[test]
    fn names_are_kept_in_the_state_directory() {
        let dir = tempfile::tempdir().unwrap();
        let (names, warning) = NetworkNames::load(dir.path(), 0);
        assert!(warning.is_none());
        // Writes forget by the clock, so the visits are now.
        let t = crate::layers::now_ms();
        let names = Arc::new(names);
        let id = home(None).id;
        names.visit(&home(None), derived(), t, false);
        names.set_name(&id, Some("家里")).unwrap();
        let mut cafe = home(Some("Cafe"));
        cafe.id = "fedcba9876543210".into();
        names.visit(&cafe, derived(), t + 5, true);
        names.save(t + 5).unwrap();

        let (loaded, _) = NetworkNames::load(dir.path(), t + 5);
        let list = loaded.list();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].name, "Cafe", "the most recent first");
        assert_eq!(list[1].name, "家里");
        assert!(loaded.is_whole(&cafe.id) && !loaded.is_whole(&id));
        assert_eq!(list[1].gateway.as_deref(), Some("192.168.1.1"));

        // Unnamed networks are forgotten after 90 days; named ones stay.
        let (loaded, _) = NetworkNames::load(dir.path(), t + 5 + FORGET_MS);
        let list = loaded.list();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].name, "家里");
    }

    #[test]
    fn only_the_active_kernel_saves_network_changes() {
        let dir = tempfile::tempdir().unwrap();
        let now = crate::layers::now_ms();
        let load = || Arc::new(NetworkNames::load(dir.path(), now).0);
        let old = load();
        let network = home(None);
        old.visit(&network, derived(), now, false);
        old.retire(true);
        let new = load();
        new.set_name(&network.id, Some("new")).unwrap();
        old.visit(&network, derived(), now + 1, true);
        assert_eq!(load().list()[0].name, "new");

        // A failed takeover returns the file to the original kernel.
        old.retire(false);
        old.set_name(&network.id, Some("recovered")).unwrap();
        assert_eq!(load().list()[0].name, "recovered");
    }

    #[test]
    fn an_unreadable_file_is_ignored_with_a_warning() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(FILE), b"{not json").unwrap();
        let (names, warning) = NetworkNames::load(dir.path(), 0);
        assert_eq!(
            warning.unwrap().problem,
            rivulet_control::StateProblemKind::Unreadable
        );
        assert!(names.list().is_empty());
        std::fs::write(dir.path().join(FILE), br#"{"version":9,"networks":{}}"#).unwrap();
        assert_eq!(
            NetworkNames::load(dir.path(), 0).1,
            Some(StateProblem::unsupported_version(
                StateStore::NetworkNames,
                9
            ))
        );
    }
}
