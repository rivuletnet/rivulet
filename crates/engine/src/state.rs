//! Runtime state (selector choices and mode) and its persistence.
use rivulet_control::{
    StateProblem, StateStore,
    types::{HistoryLayer, HistorySource, ManagedRevision, Overlay},
};
use rivulet_core::tag::Tag;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs, io,
    io::Write,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

/// Mode in effect when no mode was ever set.
pub const DEFAULT_MODE: &str = "rule";
pub(crate) const STATE_FILE: &str = "runtime-state.json";
pub(crate) const HISTORY_FILE: &str = "config-history.json";

/// Format of [`STATE_FILE`]. Files from before it have none, which means 1.
pub(crate) const STATE_VERSION: u32 = 1;

pub(crate) fn version_one() -> u32 {
    1
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct StateFile {
    #[serde(default = "version_one")]
    version: u32,
    #[serde(default)]
    mode: Option<String>,
    #[serde(default)]
    selectors: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    invalid_selections: BTreeMap<Tag, Tag>,
}

#[derive(Debug)]
struct Data {
    mode: String,
    /// Explicit choices only; a selector absent here uses its default.
    selectors: BTreeMap<Tag, Tag>,
    /// Picks whose member is missing, in effect again once it is back.
    invalid_selections: BTreeMap<Tag, Tag>,
}

/// Gives groups and members in `picks` their new names; whether any had one.
pub(crate) fn follow(
    picks: &mut BTreeMap<Tag, Tag>,
    migration: &crate::subscriptions::Migration,
) -> bool {
    let moved = |tag: &Tag| migration.get(tag).cloned().flatten();
    if !picks
        .iter()
        .any(|(group, member)| moved(group).is_some() || moved(member).is_some())
    {
        return false;
    }
    *picks = std::mem::take(picks)
        .into_iter()
        .map(|(group, member)| {
            (
                moved(&group).unwrap_or(group),
                moved(&member).unwrap_or(member),
            )
        })
        .collect();
    true
}

/// What [`RuntimeStore::retain`] changed, as (group, member).
#[derive(Debug, Default)]
pub(crate) struct Reconciled {
    /// Picks whose member is missing now.
    pub reset: Vec<(Tag, Tag)>,
    /// Remembered picks whose member is back.
    pub restored: Vec<(Tag, Tag)>,
}

/// Selector choices and mode, written atomically to the state directory after
/// every change.
#[derive(Debug)]
pub(crate) struct RuntimeStore {
    path: PathBuf,
    data: Mutex<Data>,
    // Serializes writers so the temporary file is never shared.
    write: Mutex<()>,
}
impl RuntimeStore {
    /// Reads the state file. A missing file is an empty state; an unreadable
    /// one, or one in a newer format, is reported and replaced by an empty
    /// state.
    pub fn load(dir: &Path) -> (Self, Option<StateProblem>) {
        let path = dir.join(STATE_FILE);
        let (file, warning) = match fs::read(&path) {
            Ok(bytes) => match serde_json::from_slice::<StateFile>(&bytes) {
                Ok(file) if file.version > STATE_VERSION => (
                    StateFile::default(),
                    Some(StateProblem::unsupported_version(
                        StateStore::RuntimeState,
                        file.version.into(),
                    )),
                ),
                Ok(file) => (file, None),
                Err(e) => (
                    StateFile::default(),
                    Some(StateProblem::unreadable(StateStore::RuntimeState, e)),
                ),
            },
            Err(e) if e.kind() == io::ErrorKind::NotFound => (StateFile::default(), None),
            Err(e) => (
                StateFile::default(),
                Some(StateProblem::unreadable(StateStore::RuntimeState, e)),
            ),
        };
        let selectors = file
            .selectors
            .iter()
            .filter_map(|(g, m)| Some((Tag::new(g).ok()?, Tag::new(m).ok()?)))
            .collect();
        let store = Self {
            path,
            data: Mutex::new(Data {
                mode: file
                    .mode
                    .filter(|m| !m.is_empty())
                    .unwrap_or_else(|| DEFAULT_MODE.into()),
                selectors,
                invalid_selections: file.invalid_selections,
            }),
            write: Mutex::new(()),
        };
        (store, warning)
    }
    pub fn mode(&self) -> String {
        self.data.lock().unwrap().mode.clone()
    }
    pub fn set_mode(&self, mode: String) {
        self.data.lock().unwrap().mode = mode;
    }
    /// A returning pick takes priority over a temporary replacement. Keep
    /// the missing name too, to distinguish it from a group never selected.
    pub fn choice(&self, group: &Tag, member: impl Fn(&Tag) -> bool) -> Option<Tag> {
        let data = self.data.lock().unwrap();
        let picks = [&data.invalid_selections, &data.selectors].map(|picks| picks.get(group));
        picks
            .into_iter()
            .flatten()
            .find(|pick| member(pick))
            .or(picks[0])
            .or(picks[1])
            .cloned()
    }
    pub fn selected(&self, group: &Tag) -> Option<Tag> {
        self.data.lock().unwrap().selectors.get(group).cloned()
    }
    pub fn select(&self, group: Tag, member: Tag) {
        let mut data = self.data.lock().unwrap();
        data.invalid_selections.remove(&group);
        data.selectors.insert(group, member);
    }
    /// Forgets the choice, so the selector uses its default.
    pub fn unselect(&self, group: &Tag) {
        let mut data = self.data.lock().unwrap();
        data.invalid_selections.remove(group);
        data.selectors.remove(group);
    }
    /// Sorts the picks by whether their member is there now, as `valid`
    /// tells; `None` means the group is gone, and its pick with it. A pick
    /// whose member is missing is remembered and comes back with it, unless
    /// another one was made since.
    pub fn retain(&self, mut valid: impl FnMut(&Tag, &Tag) -> Option<bool>) -> Reconciled {
        let mut result = Reconciled::default();
        let mut data = self.data.lock().unwrap();
        let Data {
            selectors,
            invalid_selections,
            ..
        } = &mut *data;
        invalid_selections.retain(|group, member| match valid(group, member) {
            Some(true) => {
                selectors.insert(group.clone(), member.clone());
                result.restored.push((group.clone(), member.clone()));
                false
            }
            Some(false) => true,
            None => false,
        });
        selectors.retain(|group, member| match valid(group, member) {
            Some(true) => true,
            Some(false) => {
                // An earlier pick still waits: this member only stood in.
                invalid_selections
                    .entry(group.clone())
                    .or_insert_with(|| member.clone());
                result.reset.push((group.clone(), member.clone()));
                false
            }
            None => false,
        });
        result
    }
    /// Follows renamed groups and members. A node that is gone stays the
    /// pick here: [`Self::retain`] remembers it.
    pub fn move_selections(
        &self,
        migration: &crate::subscriptions::Migration,
        defaults: impl IntoIterator<Item = (Tag, Tag)>,
    ) -> bool {
        let mut data = self.data.lock().unwrap();
        let mut changed = false;
        let Data {
            selectors,
            invalid_selections,
            ..
        } = &mut *data;
        for picks in [selectors, invalid_selections] {
            changed |= follow(picks, migration);
        }
        for (group, member) in defaults {
            if let std::collections::btree_map::Entry::Vacant(slot) = data.selectors.entry(group) {
                slot.insert(member);
                changed = true;
            }
        }
        changed
    }

    pub fn selection_facts(&self) -> (BTreeMap<Tag, Tag>, BTreeMap<Tag, Tag>) {
        let data = self.data.lock().unwrap();
        (data.selectors.clone(), data.invalid_selections.clone())
    }
    pub fn persist(&self) -> io::Result<()> {
        let _guard = self.write.lock().unwrap();
        let file = {
            let data = self.data.lock().unwrap();
            StateFile {
                version: STATE_VERSION,
                mode: Some(data.mode.clone()),
                invalid_selections: data.invalid_selections.clone(),
                selectors: data
                    .selectors
                    .iter()
                    .map(|(g, m)| (g.to_string(), m.to_string()))
                    .collect(),
            }
        };
        let bytes = serde_json::to_vec_pretty(&file).map_err(io::Error::other)?;
        write_atomic(&self.path, &bytes)
    }
}

/// Puts the picks a change made back to `before` in the saved state, each that
/// is still as in `after`; without that, each that differs. A failed restore keeps the journal for retry.
pub(crate) fn restore_selections(
    dir: &Path,
    before: &BTreeMap<Tag, Tag>,
    after: Option<&BTreeMap<Tag, Tag>>,
) -> io::Result<()> {
    let path = dir.join(STATE_FILE);
    let mut file = match fs::read(&path) {
        Ok(bytes) => {
            let file = serde_json::from_slice::<StateFile>(&bytes)?;
            if file.version > STATE_VERSION {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "cannot restore newer runtime-state.json",
                ));
            }
            file
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => StateFile::default(),
        Err(e) => return Err(e),
    };
    let now: BTreeMap<Tag, Tag> = file
        .selectors
        .iter()
        .filter_map(|(g, m)| Some((Tag::new(g).ok()?, Tag::new(m).ok()?)))
        .collect();
    let mut groups: Vec<_> = before.keys().chain(now.keys()).collect();
    if let Some(after) = after {
        groups.extend(after.keys());
        groups.retain(|group| {
            before.get(*group) != after.get(*group) && after.get(*group) == now.get(*group)
        });
    }
    for group in groups {
        file.invalid_selections.remove(group);
        match before.get(group) {
            Some(member) => file.selectors.insert(group.to_string(), member.to_string()),
            None => file.selectors.remove(group.as_str()),
        };
    }
    file.version = STATE_VERSION;
    let bytes = serde_json::to_vec_pretty(&file).map_err(io::Error::other)?;
    write_atomic(&path, &bytes)
}

/// Replaces `path` with `bytes` so readers see either the old or the new file.
/// Only the owner may read it: what the kernel remembers tells where its user
/// has been.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    let mut file = rivulet_core::fs::create_private(&tmp)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    fs::rename(&tmp, path)
}

/// A generation retained for rollback and inspection. `config.history`
/// lists what it changed, `config.get` returns its content.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Revision {
    /// The configuration in use then, or the one converted, for a
    /// conversion generation. Absent when it is not known, or the
    /// configuration is gone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    /// Credential-free report for a converted profile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversion_report: Option<rivulet_config::import::Report>,
    /// The generation and its complete configuration.
    pub snapshot: Document,
    /// Comments of the file that changed without changing routing.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rule_notes: Vec<rivulet_control::types::HistoryRuleNote>,
    /// Difference from the preceding generation.
    #[serde(deserialize_with = "rivulet_control::deserialize_plan")]
    pub diff: rivulet_config::Plan,
    /// Application time in Unix milliseconds.
    pub applied_at_ms: u64,
    /// Operator supplied at apply time.
    pub actor: Option<String>,
    /// The account logged in over HTTP that made the change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    /// The paired device it was changed from, by its `id` in `link.status`;
    /// `actor` is then what that device is called here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_device: Option<String>,
    /// Directory relative rule-set paths of this generation are resolved
    /// against, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_dir: Option<String>,
    /// The configuration file layer of this generation, when temporary
    /// modifications were stacked on it; absent when `snapshot.config` is
    /// the file layer itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_config: Option<Arc<serde_json::Value>>,
    /// The provider source when this generation was managed. The retained
    /// configuration contains the accepted routing sections.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub managed: Option<ManagedRevision>,
    /// Temporary modifications included in this generation, in stacking
    /// order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub overlays: Vec<Overlay>,
    /// How many nodes each subscription had, when it had been downloaded.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub brought: BTreeMap<String, u64>,
    /// What made this generation. Absent in entries saved by daemons that
    /// did not record it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<HistorySource>,
    /// Temporary modifications this change dropped because they no longer
    /// applied on top of it, with why.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub invalidated: Vec<rivulet_control::OverlayInvalidation>,
    /// What differs from the preceding retained generation besides what
    /// `diff` itemizes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changed: Vec<HistoryLayer>,
}

/// A generation's configuration.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Document {
    /// Configuration generation.
    pub generation: u64,
    /// Complete configuration document.
    pub config: Arc<serde_json::Value>,
}

/// Private disk envelope: `original` and `device` stay off the control API.
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Retained {
    #[serde(flatten)]
    pub entry: Revision,
    /// Which version of its configuration file (`crate::versions`) the file
    /// layer was. Absent when the layer was only in memory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original: Option<String>,
    /// This generation's device settings, kept off the control API like
    /// `original`. Absent in entries saved by daemons that did not record
    /// them, and in converted generations, which ran with another
    /// profile's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<serde_json::Value>,
    /// The generations before it that were the same and are not retained
    /// themselves, oldest first. Whoever made them or changed something on
    /// top of them goes back to them by their number.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub folded: Vec<Folded>,
}

/// What a generation had of its own that is retained as part of a later one
/// that is the same (`crate::history::collapse`).
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Folded {
    pub generation: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    /// The file can have had another text, such as other comments.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<u64>,
}

impl Retained {
    fn itself(&self) -> Folded {
        Folded {
            generation: self.entry.snapshot.generation,
            profile: self.entry.profile.clone(),
            version: self.version,
        }
    }

    /// Takes in the generation just before it, which is the same.
    pub fn fold(&mut self, before: &Self) {
        let mut folded = before.folded.clone();
        folded.push(before.itself());
        folded.append(&mut self.folded);
        self.folded = folded;
    }

    /// `generation`, when this is it or it is part of this: of `profile`,
    /// when one is named.
    pub fn as_generation(&self, generation: u64, profile: Option<&str>) -> Option<Folded> {
        let mut all = std::iter::once(self.itself()).chain(self.folded.iter().cloned());
        all.find(|one| {
            one.generation == generation && (profile.is_none() || one.profile.as_deref() == profile)
        })
    }
}

impl std::fmt::Debug for Retained {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Retained")
            .field("generation", &self.entry.snapshot.generation)
            .finish_non_exhaustive()
    }
}

impl std::ops::Deref for Retained {
    type Target = Revision;
    fn deref(&self) -> &Self::Target {
        &self.entry
    }
}

/// The newest generation retained, 0 without one.
pub(crate) fn last_generation(dir: &Path) -> io::Result<u64> {
    #[derive(Deserialize)]
    struct Entry {
        snapshot: Numbered,
    }
    #[derive(Deserialize)]
    struct Numbered {
        generation: u64,
    }
    match fs::read(dir.join(HISTORY_FILE)) {
        Ok(bytes) => Ok(serde_json::from_slice::<Vec<Entry>>(&bytes)
            .ok()
            .and_then(|entries| entries.last().map(|entry| entry.snapshot.generation))
            .unwrap_or_default()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(0),
        Err(e) => Err(e),
    }
}

/// Reads the retained history. A missing file is an empty history; an
/// unreadable one is reported so startup can preserve it.
pub(crate) fn load_history(
    dir: &Path,
    registry: &crate::Registry,
) -> (Vec<Retained>, Option<StateProblem>) {
    let bytes = match fs::read(dir.join(HISTORY_FILE)) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return (vec![], None),
        Err(e) => {
            return (
                vec![],
                Some(StateProblem::unreadable(StateStore::ConfigHistory, e)),
            );
        }
    };
    match decode_history(&bytes, registry) {
        Ok((mut entries, converted)) => {
            // Earlier daemons could leave generations that show no change
            // or repeat the one before; bring them to the rule.
            let normalized = crate::history::normalize(&mut entries);
            let warning = (converted || normalized)
                .then(|| store_history(dir, &entries).err())
                .flatten()
                .map(|e| StateProblem::save_failed(StateStore::ConfigHistory, e));
            (entries, warning)
        }
        Err(e) => (
            vec![],
            Some(StateProblem::unreadable(StateStore::ConfigHistory, e)),
        ),
    }
}

// Earlier daemons also itemized what did not change. Old overlay operations
// use a different wire format. Split their already
// materialized snapshots before decoding the retained entry with today's types.
fn decode_history(bytes: &[u8], registry: &crate::Registry) -> io::Result<(Vec<Retained>, bool)> {
    use rivulet_config::structure::{convert, legacy};
    use serde_json::{Value, json};
    let mut entries: Vec<Value> = serde_json::from_slice(bytes)?;
    let mut changed = false;
    for entry in &mut entries {
        if let Some(items) = entry["diff"]["components"].as_array_mut() {
            items.retain(|c| c["change"] != "unchanged");
        }
        use rivulet_config::structure::prerelease;
        if let Some(value) = entry.get_mut("device") {
            let before = value.clone();
            prerelease::device(value);
            changed |= *value != before;
        }
        for path in ["/snapshot/config", "/file_config"] {
            if let Some(value) = entry.pointer_mut(path) {
                let before = value.clone();
                prerelease::profile(value);
                changed |= *value != before;
            }
        }
        for layer in entry
            .get_mut("overlays")
            .and_then(Value::as_array_mut)
            .into_iter()
            .flatten()
        {
            if let Some(ops) = layer.get_mut("ops") {
                prerelease::ops(ops);
            }
        }
        if !legacy(&entry["snapshot"]["config"]) && !legacy(&entry["file_config"]) {
            continue;
        }
        changed = true;
        let portable = |value: &Value| {
            if !legacy(value) {
                return Ok(value.clone());
            }
            convert(&value.to_string(), registry)
                .map(|split| split.config)
                .map_err(|_| io::Error::other("invalid legacy history configuration"))
        };
        let effective = &entry["snapshot"]["config"];
        let file = entry
            .get("file_config")
            .filter(|f| !f.is_null())
            .unwrap_or(effective);
        let original = legacy(file).then(|| file.to_string());
        let file = portable(file)?;
        entry["snapshot"]["config"] = portable(effective)?;
        entry["file_config"] = file;
        if let Some(original) = original {
            entry["original"] = Value::String(original);
        }
        entry["overlays"] = json!([]);
        entry["invalidated"] = json!([]);
    }
    Ok((
        entries
            .into_iter()
            .map(serde_json::from_value)
            .collect::<Result<_, _>>()?,
        changed,
    ))
}
pub(crate) fn store_history<'a>(
    dir: &Path,
    entries: impl IntoIterator<Item = &'a Retained>,
) -> io::Result<()> {
    let entries: Vec<_> = entries.into_iter().collect();
    let bytes = serde_json::to_vec(&entries).map_err(io::Error::other)?;
    crate::device::write_private(&dir.join(HISTORY_FILE), &bytes)
}
