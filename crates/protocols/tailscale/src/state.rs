//! What survives restarts, inside the configured directory: in
//! `state.json` the machine key, the node key, the node key it replaced,
//! and a new node key still waiting for approval; in `prefs.json` choices
//! made through the control interface (the exit node); in `netmap.json` the
//! last network map, with which a restart works before the control server
//! answers, or without it. A directory the configuration does not name also
//! says in `endpoint` which endpoint uses it (see [`directory`]).
//! Files are written whole (to a temporary file that is then renamed) and
//! readable only by their owner.
use crate::{
    Error,
    key::{NodePublic, PrivateKey, PrivateKeyText},
    netmap::Netmap,
    settings::DEFAULT_STATE_DIRECTORY,
};
use rivulet_core::{component::Sibling, tag::Tag};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const FILE: &str = "state.json";
const PREFS: &str = "prefs.json";
const MAP: &str = "netmap.json";
const OWNER: &str = "endpoint";
/// How long a changed map settles before it is written.
const MAP_SETTLE: Duration = Duration::from_secs(5);
/// The least time between two writes of the map: peers' addresses change
/// all day, and an older one costs little (the control server corrects it).
const MAP_PACE: Duration = Duration::from_secs(15 * 60);

/// Choices made at runtime, kept in [`PREFS`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Prefs {
    /// The exit node chosen with `tailscale.set_exit_node`, over the
    /// `exit_node` setting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_node: Option<String>,
    /// No exit node, whatever the `exit_node` setting says.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub exit_node_off: bool,
}

/// What `tailscale.set_exit_node` chose.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ExitChoice {
    /// Nothing: the `exit_node` setting applies.
    #[default]
    Setting,
    /// No exit node.
    Off,
    /// This exit node.
    Node(String),
}

impl Prefs {
    /// The exit node choice.
    pub fn exit_choice(&self) -> ExitChoice {
        match (&self.exit_node, self.exit_node_off) {
            (Some(node), _) => ExitChoice::Node(node.clone()),
            (None, true) => ExitChoice::Off,
            (None, false) => ExitChoice::Setting,
        }
    }

    /// Records the exit node choice.
    pub fn set_exit_choice(&mut self, choice: &ExitChoice) {
        (self.exit_node, self.exit_node_off) = match choice {
            ExitChoice::Setting => (None, false),
            ExitChoice::Off => (None, true),
            ExitChoice::Node(node) => (Some(node.clone()), false),
        };
    }
}

#[derive(Serialize, Deserialize)]
struct StoredPrefs {
    version: u32,
    #[serde(flatten)]
    prefs: Prefs,
}

/// The persisted keys.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct State {
    /// Identifies this device to the control server.
    pub machine: PrivateKey,
    /// The registered node key (the WireGuard identity), if any.
    pub node: Option<PrivateKey>,
    /// The node key `node` replaced, sent along when registering a new one.
    pub old_node: Option<PrivateKey>,
    /// A new node key registered but not yet authorized. Kept until the
    /// server authorizes or rejects it, so that a login approved while the
    /// connection was down still applies to the key Rivulet uses.
    pub pending: Option<PrivateKey>,
}

#[derive(Serialize, Deserialize)]
struct Stored {
    version: u32,
    machine_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    node_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    old_node_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pending_node_key: Option<String>,
}

fn state_error(path: &Path, what: &str, error: impl std::fmt::Display) -> Error {
    Error::State(format!("{what} {}: {error}", path.display()))
}

/// The directory of `tag`, which does not name one: every endpoint is a node
/// of its own, so no two may share one. The first gets
/// [`DEFAULT_STATE_DIRECTORY`], the others that name with a number. An
/// endpoint keeps the directory it had, also when another one now comes before
/// it, when the other one goes, and when it is renamed.
pub fn directory(tag: &Tag, siblings: &[Sibling], resolve: impl Fn(&Path) -> PathBuf) -> PathBuf {
    let numbered = |n: usize| match n {
        1 => resolve(Path::new(DEFAULT_STATE_DIRECTORY)),
        n => resolve(Path::new(&format!("{DEFAULT_STATE_DIRECTORY}-{n}"))),
    };
    let named: Vec<PathBuf> = siblings
        .iter()
        .filter_map(|s| s.settings.get("state_directory")?.as_str())
        .map(|dir| resolve(Path::new(dir)))
        .collect();
    let unnamed: Vec<&Sibling> = siblings
        .iter()
        .filter(|s| s.settings.get("state_directory").is_none())
        .collect();
    let mut given: Vec<(&Tag, PathBuf)> = Vec::new();
    // Those used before.
    for n in 1.. {
        let dir = numbered(n);
        if n > 1 && !dir.exists() {
            break;
        }
        let Ok(owner) = fs::read_to_string(dir.join(OWNER)) else {
            continue;
        };
        if let Some(sibling) = unnamed.iter().find(|s| s.previous.as_str() == owner)
            && !named.contains(&dir)
            && !given.iter().any(|(tag, _)| *tag == &sibling.tag)
        {
            given.push((&sibling.tag, dir));
        }
    }
    for sibling in unnamed {
        if given.iter().any(|(tag, _)| *tag == &sibling.tag) {
            continue;
        }
        let dir = (1..)
            .map(|n| (n, numbered(n)))
            .find(|(n, dir)| {
                // The first is also that of the only endpoint of another
                // configuration in this place, whatever its name there.
                (*n == 1 || !dir.exists())
                    && !named.contains(dir)
                    && !given.iter().any(|(_, taken)| taken == dir)
            })
            .map(|(_, dir)| dir)
            .expect("numbers do not run out");
        given.push((&sibling.tag, dir));
    }
    given
        .into_iter()
        .find(|(name, _)| *name == tag)
        .map_or_else(|| numbered(1), |(_, dir)| dir)
}

/// The state directory.
#[derive(Clone, Debug)]
pub struct StateDir {
    path: PathBuf,
    prefs_blocked: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl StateDir {
    /// Uses `path`, creating it (owner-only) if missing.
    pub fn open(path: impl Into<PathBuf>) -> Result<Self, Error> {
        let path = path.into();
        #[cfg(unix)]
        let created = {
            let mut builder = fs::DirBuilder::new();
            std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
            builder.recursive(true).create(&path)
        };
        #[cfg(windows)]
        let created = rivulet_windows::fs::create_private_dir(&path);
        created.map_err(|e| state_error(&path, "creating", e))?;
        Ok(Self {
            path,
            prefs_blocked: Default::default(),
        })
    }

    /// Records which endpoint uses the directory.
    pub fn set_owner(&self, endpoint: &str) -> Result<(), Error> {
        if fs::read_to_string(self.path.join(OWNER)).is_ok_and(|owner| owner == endpoint) {
            return Ok(());
        }
        self.write(OWNER, endpoint.as_bytes())
    }

    /// Loads the keys, or creates a machine key on first use.
    pub fn load(&self) -> Result<State, Error> {
        let path = self.path.join(FILE);
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let state = State {
                    machine: PrivateKey::generate(),
                    node: None,
                    old_node: None,
                    pending: None,
                };
                self.save(&state)?;
                return Ok(state);
            }
            Err(e) => return Err(state_error(&path, "reading", e)),
        };
        let stored: Stored =
            serde_json::from_str(&text).map_err(|e| state_error(&path, "parsing", e))?;
        if stored.version != 1 {
            return Err(state_error(
                &path,
                "reading",
                format!("unknown version {}", stored.version),
            ));
        }
        let key =
            |text: &str| PrivateKey::from_text(text).map_err(|e| state_error(&path, "parsing", e));
        Ok(State {
            machine: key(&stored.machine_key)?,
            node: stored.node_key.as_deref().map(key).transpose()?,
            old_node: stored.old_node_key.as_deref().map(key).transpose()?,
            pending: stored.pending_node_key.as_deref().map(key).transpose()?,
        })
    }

    fn read_prefs(&self) -> Result<Prefs, Error> {
        let path = self.path.join(PREFS);
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Prefs::default()),
            Err(e) => return Err(state_error(&path, "reading", e)),
        };
        let stored: StoredPrefs =
            serde_json::from_slice(&bytes).map_err(|e| state_error(&path, "parsing", e))?;
        if stored.version != 1 {
            return Err(state_error(
                &path,
                "reading",
                format!("unknown version {}", stored.version),
            ));
        }
        Ok(stored.prefs)
    }

    fn recover_prefs(&self) -> Result<Prefs, Error> {
        use std::sync::atomic::Ordering;
        let path = self.path.join(PREFS);
        if self.prefs_blocked.load(Ordering::Relaxed) {
            return Err(state_error(
                &path,
                "recovering",
                "writes disabled for this run",
            ));
        }
        self.read_prefs().or_else(|e| {
            let message = rivulet_core::fs::quarantine(&path, e).map_err(|e| {
                self.prefs_blocked.store(true, Ordering::Relaxed);
                Error::State(e.to_string())
            })?;
            tracing::warn!("{message}");
            Ok(Prefs::default())
        })
    }

    /// A damaged preference never prevents the endpoint from starting.
    pub fn load_prefs(&self) -> Prefs {
        self.recover_prefs().unwrap_or_else(|e| {
            tracing::warn!("{e}");
            Prefs::default()
        })
    }

    /// Replaces the runtime choices.
    pub fn save_prefs(&self, prefs: &Prefs) -> Result<(), Error> {
        self.recover_prefs()?;
        let stored = StoredPrefs {
            version: 1,
            prefs: prefs.clone(),
        };
        self.write(PREFS, &serde_json::to_vec_pretty(&stored)?)
    }

    /// Replaces the stored keys.
    pub fn save(&self, state: &State) -> Result<(), Error> {
        let stored = Stored {
            version: 1,
            machine_key: state.machine.to_text(),
            node_key: state.node.as_ref().map(PrivateKey::to_text),
            old_node_key: state.old_node.as_ref().map(PrivateKey::to_text),
            pending_node_key: state.pending.as_ref().map(PrivateKey::to_text),
        };
        self.write(FILE, &serde_json::to_vec_pretty(&stored)?)
    }

    /// The map of the last run, if there is one in this format, from this
    /// control server.
    fn load_map(&self, control_url: &str) -> Option<Netmap> {
        let bytes = fs::read(self.path.join(MAP)).ok()?;
        match serde_json::from_slice::<StoredMap>(&bytes) {
            Ok(stored) if stored.version == 1 && stored.control_url == control_url => {
                Some(stored.netmap.into_owned())
            }
            Ok(_) => None,
            Err(error) => {
                tracing::warn!(%error, "ignoring an unreadable network map");
                None
            }
        }
    }

    /// Writes `name` whole, owner-only, through a temporary file.
    fn write(&self, name: &str, text: &[u8]) -> Result<(), Error> {
        let path = self.path.join(name);
        let temporary = self.path.join(format!("{name}.tmp"));
        let write = || -> std::io::Result<()> {
            let mut options = fs::OpenOptions::new();
            options.write(true).create(true).truncate(true);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
            let mut file = options.open(&temporary)?;
            file.write_all(text)?;
            file.sync_all()?;
            fs::rename(&temporary, &path)?;
            // Make the rename itself durable.
            rivulet_core::fs::sync_dir(&self.path)
        };
        write().map_err(|e| state_error(&path, "writing", e))
    }
}

#[derive(Serialize, Deserialize)]
struct StoredMap<'a> {
    version: u32,
    control_url: std::borrow::Cow<'a, str>,
    netmap: std::borrow::Cow<'a, Netmap>,
}

/// Keeps the last network map on disk, written like the keys. It serves
/// only the node key and control server it came from, until that key
/// expires; a login the server no longer accepts removes it.
pub(crate) struct MapStore {
    dir: StateDir,
    control_url: String,
    /// What the file holds.
    stored: Option<Netmap>,
    written: Option<Instant>,
    due: Option<Instant>,
}

impl MapStore {
    pub(crate) fn new(dir: StateDir, control_url: String) -> Self {
        Self {
            dir,
            control_url,
            stored: None,
            written: None,
            due: None,
        }
    }

    /// The map of the last run, if it still admits the node with key `me`.
    pub(crate) fn load(&mut self, me: &NodePublic, now: i64) -> Option<Netmap> {
        self.stored = self.dir.load_map(&self.control_url);
        self.stored.clone().filter(|map| map.admits(me, now))
    }

    /// The map changed: it is due to be written, that of another
    /// node key without the pace.
    pub(crate) fn changed(&mut self, map: &Netmap, now: Instant) {
        let key = |map: &Netmap| map.node.as_ref().map(|n| n.key);
        let settled = now + MAP_SETTLE;
        let due = match (&self.stored, self.written) {
            (Some(stored), Some(at)) if key(stored) == key(map) => settled.max(at + MAP_PACE),
            _ => settled,
        };
        self.due = Some(self.due.map_or(due, |at| at.min(due)));
    }

    pub(crate) fn due(&self) -> Option<Instant> {
        self.due
    }

    /// Writes `map` if it says something the file does not.
    pub(crate) async fn write(&mut self, map: &Netmap, now: Instant) {
        self.due = None;
        let map = map.lasting();
        if self.stored.as_ref() == Some(&map) {
            return;
        }
        self.written = Some(now);
        let (dir, control_url) = (self.dir.clone(), self.control_url.clone());
        let written = tokio::task::spawn_blocking(move || {
            let text = serde_json::to_vec(&StoredMap {
                version: 1,
                control_url: control_url.into(),
                netmap: std::borrow::Cow::Borrowed(&map),
            })?;
            dir.write(MAP, &text).map(|()| map)
        })
        .await;
        match written {
            Ok(Ok(map)) => self.stored = Some(map),
            Ok(Err(error)) => tracing::warn!(%error, "the network map was not kept"),
            Err(error) => tracing::warn!(%error, "the network map was not kept"),
        }
    }

    /// The login no longer holds: the map must not outlive it.
    pub(crate) fn forget(&mut self) {
        self.stored = None;
        self.due = None;
        let path = self.dir.path.join(MAP);
        if let Err(error) = fs::remove_file(&path)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!(path = %path.display(), %error, "the old network map was not removed");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// The directories of the endpoints, given as name, name before and the
    /// directory configured, which they then use.
    fn place(base: &Path, endpoints: &[(&str, &str, Option<&str>)]) -> Vec<String> {
        let siblings: Vec<Sibling> = endpoints
            .iter()
            .map(|(tag, previous, dir)| Sibling {
                tag: Tag::new(tag).unwrap(),
                previous: Tag::new(previous).unwrap(),
                settings: dir.map_or(json!({}), |dir| json!({"state_directory": dir})),
            })
            .collect();
        siblings
            .iter()
            .filter(|s| s.settings.get("state_directory").is_none())
            .map(|s| {
                let dir = directory(&s.tag, &siblings, |p| base.join(p));
                StateDir::open(&dir)
                    .and_then(|d| d.set_owner(s.tag.as_str()))
                    .unwrap();
                dir.file_name().unwrap().to_str().unwrap().to_owned()
            })
            .collect()
    }

    #[test]
    fn every_endpoint_keeps_a_directory_of_its_own() {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path();
        // From before directories were marked.
        fs::create_dir(base.join("tailscale")).unwrap();
        assert_eq!(place(base, &[("mine", "mine", None)]), ["tailscale"]);
        // The followed device adds one, which comes first.
        let both = [("ts", "ts", None), ("mine", "mine", None)];
        assert_eq!(place(base, &both), ["tailscale-2", "tailscale"]);
        assert_eq!(place(base, &both), ["tailscale-2", "tailscale"]);
        // Alone or renamed, it is still the same node.
        assert_eq!(place(base, &[("ts", "ts", None)]), ["tailscale-2"]);
        assert_eq!(place(base, &[("home", "ts", None)]), ["tailscale-2"]);
        assert_eq!(place(base, &[("home", "home", None)]), ["tailscale-2"]);
        // A new one does not get what another left, but for the first.
        let more = [
            ("home", "home", None),
            ("a", "a", None),
            ("b", "b", None),
            ("c", "c", Some("tailscale-3")),
        ];
        assert_eq!(
            place(base, &more),
            ["tailscale-2", "tailscale", "tailscale-4"]
        );
    }

    #[test]
    fn creates_saves_and_reloads() {
        let dir = tempfile::tempdir().unwrap();
        let state_dir = StateDir::open(dir.path().join("nested/ts")).unwrap();
        let first = state_dir.load().unwrap();
        assert!(first.node.is_none());
        assert_eq!(state_dir.load().unwrap(), first, "machine key is stable");
        let next = State {
            node: Some(PrivateKey::generate()),
            old_node: Some(PrivateKey::generate()),
            pending: Some(PrivateKey::generate()),
            ..first.clone()
        };
        state_dir.save(&next).unwrap();
        assert_eq!(state_dir.load().unwrap(), next);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(dir.path().join("nested/ts/state.json"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
            let mode = fs::metadata(dir.path().join("nested/ts"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o700);
        }
        fs::write(dir.path().join("nested/ts/state.json"), "{").unwrap();
        assert!(matches!(state_dir.load(), Err(Error::State(_))));
    }

    #[test]
    fn prefs_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let state_dir = StateDir::open(dir.path()).unwrap();
        assert_eq!(state_dir.load_prefs(), Prefs::default());
        let mut prefs = Prefs::default();
        prefs.set_exit_choice(&ExitChoice::Node("home-router".into()));
        state_dir.save_prefs(&prefs).unwrap();
        assert_eq!(state_dir.load_prefs(), prefs);
        prefs.set_exit_choice(&ExitChoice::Off);
        state_dir.save_prefs(&prefs).unwrap();
        assert_eq!(state_dir.load_prefs().exit_choice(), ExitChoice::Off);
        let text = fs::read_to_string(dir.path().join(PREFS)).unwrap();
        assert!(text.contains("\"version\": 1"), "{text}");
        fs::write(
            dir.path().join(PREFS),
            r#"{"version": 9, "exit_node": "x"}"#,
        )
        .unwrap();
        assert_eq!(state_dir.load_prefs(), Prefs::default(), "newer format");
        state_dir.save_prefs(&prefs).unwrap();
        assert_eq!(state_dir.load_prefs(), prefs);
        fs::write(dir.path().join(PREFS), "not json").unwrap();
        state_dir.save_prefs(&prefs).unwrap();
        assert_eq!(state_dir.load_prefs(), prefs);
        let backups: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with("prefs.json.unreadable-")
            })
            .map(|e| fs::read_to_string(e.path()).unwrap())
            .collect();
        assert_eq!(backups.len(), 2);
        assert!(backups.contains(&r#"{"version": 9, "exit_node": "x"}"#.to_string()));
        assert!(backups.contains(&"not json".to_owned()));
    }

    fn map(me: &NodePublic) -> Netmap {
        let mut map = Netmap {
            node: Some(crate::tailcfg::Node {
                key: *me,
                machine_authorized: true,
                home_derp: 7,
                addresses: vec!["100.64.0.1/32".parse().unwrap()],
                ..Default::default()
            }),
            ..Netmap::default()
        };
        map.peers.insert(
            2,
            crate::tailcfg::Node {
                id: 2,
                name: "peer.tailnet.example.".into(),
                key: NodePublic([2; 32]),
                key_expiry: crate::tailcfg::GoTime(Some(1_900_000_000)),
                allowed_ips: Some(vec!["10.0.0.0/24".parse().unwrap()]),
                endpoints: vec!["192.0.2.1:41641".parse().unwrap()],
                online: Some(true),
                last_seen: crate::tailcfg::GoTime(Some(1_700_000_000)),
                ..Default::default()
            },
        );
        map.derp_map.regions.insert(7, Default::default());
        map.dns_config = Some(serde_json::json!({"Domains": ["tailnet.example"]}));
        map
    }

    #[tokio::test]
    async fn the_last_map_serves_only_its_own_login() {
        let dir = tempfile::tempdir().unwrap();
        let me = NodePublic([1; 32]);
        let state = StateDir::open(dir.path()).unwrap();
        let store = |url: &str| MapStore::new(state.clone(), url.into());
        let mut first = store("https://control.example");
        assert_eq!(first.load(&me, 0), None);
        let full = map(&me);
        first.write(&full, Instant::now()).await;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(dir.path().join(MAP)).unwrap().permissions();
            assert_eq!(mode.mode() & 0o777, 0o600);
        }
        let kept = store("https://control.example").load(&me, 0).unwrap();
        assert_eq!(kept, full.lasting());
        assert_eq!(kept.peers[&2].online, None, "presence is not kept");
        assert_eq!(kept.peers[&2].endpoints, full.peers[&2].endpoints);
        assert_eq!(store("https://other.example").load(&me, 0), None);
        assert_eq!(
            store("https://control.example").load(&NodePublic([9; 32]), 0),
            None,
            "another node key"
        );
        let mut expiring = full.clone();
        expiring.node.as_mut().unwrap().key_expiry = crate::tailcfg::GoTime(Some(100));
        first.write(&expiring, Instant::now()).await;
        assert!(first.load(&me, 100).is_some());
        assert_eq!(first.load(&me, 101), None, "this node's key expired");
        first.forget();
        assert_eq!(first.load(&me, 0), None);
        assert!(!dir.path().join(MAP).exists());
    }

    #[tokio::test]
    async fn the_map_is_written_seldom_and_only_when_it_says_something_new() {
        let dir = tempfile::tempdir().unwrap();
        let me = NodePublic([1; 32]);
        let mut store = MapStore::new(StateDir::open(dir.path()).unwrap(), "x".into());
        let start = Instant::now();
        let mut map = map(&me);
        store.changed(&map, start);
        assert_eq!(store.due(), Some(start + MAP_SETTLE));
        store.write(&map, start).await;
        assert_eq!(store.due(), None);
        // Peers come and go all day: that alone writes nothing.
        fs::remove_file(dir.path().join(MAP)).unwrap();
        map.peers.get_mut(&2).unwrap().online = Some(false);
        store.changed(&map, start);
        assert_eq!(store.due(), Some(start + MAP_PACE));
        store.write(&map, start).await;
        assert!(!dir.path().join(MAP).exists());
        map.peers.get_mut(&2).unwrap().endpoints.clear();
        store.write(&map, start).await;
        assert!(dir.path().join(MAP).exists());
        // Another login does not wait.
        map.node.as_mut().unwrap().key = NodePublic([3; 32]);
        store.changed(&map, start);
        assert_eq!(store.due(), Some(start + MAP_SETTLE));
    }
}
