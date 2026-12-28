//! What each configuration's file held before, for going back to it. Every
//! configuration has versions of its own, whether it is in use or not, and
//! keeps them across restarts.
//!
//! A version is the file's text with, when the file follows a provider,
//! what the provider had sent by then. In the state directory a
//! configuration has a directory of its name, with one file for each version
//! and an index that says what each changed.
use rivulet_config::{Config, parse_config_with_device};
use rivulet_control::types::{
    ConfigView, HISTORY_NAMES, HistoryEntry, HistoryRuleNote, HistorySource, ManagedRevision,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
    sync::Arc,
};

use crate::{
    EngineError, Registry,
    device::write_private,
    history,
    layers::{self, Back, FileLayer, now_ms},
    managed::{Digest, digest},
    profiles::Past,
    state::{Document, Retained, Revision},
};

const DIR: &str = "config-versions";
const INDEX: &str = "index.json";
/// The largest content read back.
const MAX_CONTENT: usize = 256 << 20;
const LEVEL: u8 = 6;

/// A version in the index.
#[derive(Clone, Serialize, Deserialize)]
struct Mark {
    entry: HistoryEntry,
    text: Digest,
    /// The provider's sections, when it followed one that had sent some.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    provided: Option<Digest>,
    #[serde(default)]
    follows: bool,
    /// The address of the provider it followed. Older ones do not say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source: Option<String>,
}

/// What going back to a version takes.
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Content {
    pub text: Arc<str>,
    /// The configuration it made, with the provider's sections.
    pub config: Arc<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub managed: Option<ManagedRevision>,
    /// What the provider had sent, as it sent it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<Arc<str>>,
}

/// What made a version.
#[derive(Clone, Debug, Default)]
pub(crate) struct Made {
    pub source: Option<HistorySource>,
    pub actor: Option<String>,
    pub account: Option<String>,
    pub from_device: Option<String>,
    /// How many nodes each subscription had.
    pub brought: BTreeMap<String, u64>,
}

/// A file version and the comments changed by this write, if any.
pub(crate) struct Recorded {
    pub id: u64,
    pub rule_notes: Vec<HistoryRuleNote>,
}

pub(crate) struct Versions<'a> {
    dir: PathBuf,
    registry: &'a Registry,
    /// How many are kept of each configuration.
    limit: usize,
    read_only: &'a [PathBuf],
}

impl<'a> Versions<'a> {
    pub fn new(state_dir: &Path, registry: &'a Registry, limit: usize) -> Self {
        Self {
            dir: state_dir.join(DIR),
            registry,
            limit: limit.max(1),
            read_only: &[],
        }
    }

    pub fn protect(mut self, paths: &'a [PathBuf]) -> Self {
        self.read_only = paths;
        self
    }

    fn blocked(&self, profile: &str) -> bool {
        !self.read_only.is_empty() && self.read_only.contains(&self.dir.join(profile).join(INDEX))
    }

    fn read_index(&self, profile: &str) -> io::Result<Vec<Mark>> {
        let bytes = fs::read(self.dir.join(profile).join(INDEX))?;
        Ok(serde_json::from_slice(&bytes)?)
    }

    /// A missing index may be the result of an interrupted repair. Compressed
    /// versions contain both the original text and the materialized snapshot.
    /// Information only in the old index (actor, source of change) stays unknown.
    fn rebuild(&self, profile: &str, write: bool) -> io::Result<Vec<Mark>> {
        let dir = self.dir.join(profile);
        let entries = match fs::read_dir(&dir) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            other => other?,
        };
        let mut ids = Vec::new();
        for entry in entries {
            let entry = entry?;
            if let Some(id) = entry
                .file_name()
                .to_str()
                .and_then(|s| s.parse::<u64>().ok())
                && id != 0
                && entry.file_name() == id.to_string().as_str()
                && entry.file_type()?.is_file()
            {
                ids.push(id);
            }
        }
        ids.sort_unstable();
        let mut index = Vec::new();
        let mut previous = None;
        for id in ids {
            let content = match self.content(profile, id) {
                Ok(Some(content)) => content,
                Ok(None) => continue,
                // Leave unrecognizable numbered files in place. They still
                // reserve their numbers but do not hide the other versions.
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::InvalidData | io::ErrorKind::UnexpectedEof
                    ) =>
                {
                    continue;
                }
                Err(e) => return Err(e),
            };
            let mut next = retained(id, profile, &content);
            next.entry.applied_at_ms = fs::metadata(dir.join(id.to_string()))
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_millis() as u64);
            history::describe(previous.as_ref(), &mut next);
            let pair: Vec<_> = previous.iter().chain([&next]).map(|r| &r.entry).collect();
            let entry = history::list(&pair).pop().expect("one recovered version");
            index.push(Mark {
                entry,
                text: digest(&content.text),
                provided: None,
                follows: content.managed.is_some(),
                source: content
                    .managed
                    .as_ref()
                    .and_then(|m| m.source["url"].as_str().map(str::to_owned)),
            });
            previous = Some(next);
        }
        if write && !index.is_empty() {
            write_private(&dir.join(INDEX), &serde_json::to_vec(&index)?)?;
        }
        Ok(index)
    }

    pub fn startup(
        &self,
        profile: &str,
        recovery: &mut crate::format::Recovery,
    ) -> io::Result<u64> {
        let path = self.dir.join(profile).join(INDEX);
        let index = match self.read_index(profile) {
            Ok(index) => index,
            Err(e) => {
                if e.kind() != io::ErrorKind::NotFound {
                    let message = recovery.aside(&path, e)?;
                    recovery
                        .warnings
                        .push((rivulet_control::types::LogLevel::Warn, message));
                }
                match self.rebuild(
                    profile,
                    !recovery.read_only.contains(&path) && !recovery.takeover,
                ) {
                    Ok(index) => index,
                    Err(e) if recovery.takeover => return Err(e),
                    Err(e) => {
                        recovery.warnings.push((
                            rivulet_control::types::LogLevel::Warn,
                            format!("cannot rebuild {}: {e}", path.display()),
                        ));
                        Vec::new()
                    }
                }
            }
        };
        Ok(index.last().map_or(0, |mark| mark.entry.generation))
    }

    fn index(&self, profile: &str) -> io::Result<Vec<Mark>> {
        if self.blocked(profile) {
            return self.rebuild(profile, false);
        }
        match self.read_index(profile) {
            Ok(index) => Ok(index),
            Err(e) => {
                if e.kind() != io::ErrorKind::NotFound {
                    let message =
                        rivulet_core::fs::quarantine(&self.dir.join(profile).join(INDEX), e)?;
                    eprintln!("{message}");
                }
                self.rebuild(profile, true)
            }
        }
    }

    /// The newest version of a configuration, 0 without one.
    pub fn last(&self, profile: &str) -> io::Result<u64> {
        let index = self.index(profile)?;
        Ok(index.last().map_or(0, |mark| mark.entry.generation))
    }

    /// What each version changed, oldest first.
    pub fn list(&self, profile: &str) -> io::Result<Vec<HistoryEntry>> {
        let index = self.index(profile)?;
        Ok(index
            .into_iter()
            .map(|mark| HistoryEntry {
                profile: Some(profile.to_owned()),
                ..mark.entry
            })
            .collect())
    }

    /// Whether going back brings this text back.
    pub fn holds(&self, profile: &str, text: &str) -> io::Result<bool> {
        let text = digest(text);
        Ok(self.index(profile)?.iter().any(|mark| mark.text == text))
    }

    /// The last version that followed a provider.
    pub fn following(&self, profile: &str) -> io::Result<Option<Content>> {
        let index = self.index(profile)?;
        match index.iter().rfind(|mark| mark.follows) {
            Some(mark) => self.content(profile, mark.entry.generation),
            None => Ok(None),
        }
    }

    /// The address of the provider the last version that followed one did.
    pub fn followed(&self, profile: &str) -> io::Result<Option<String>> {
        let index = self.index(profile)?;
        let Some(mark) = index.into_iter().rfind(|mark| mark.follows) else {
            return Ok(None);
        };
        if mark.source.is_some() {
            return Ok(mark.source);
        }
        let content = self.content(profile, mark.entry.generation)?;
        Ok(content
            .and_then(|content| content.managed)
            .and_then(|managed| managed.source["url"].as_str().map(str::to_owned)))
    }

    fn content(&self, profile: &str, id: u64) -> io::Result<Option<Content>> {
        let packed = match fs::read(self.dir.join(profile).join(id.to_string())) {
            Ok(packed) => packed,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        let bytes = miniz_oxide::inflate::decompress_to_vec_with_limit(&packed, MAX_CONTENT)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "corrupt version"))?;
        use rivulet_config::structure::prerelease;
        let mut content: Content = serde_json::from_slice(&bytes)?;
        prerelease::profile(Arc::make_mut(&mut content.config));
        if let Some(text) =
            prerelease::upgrade(&content.text, prerelease::profile).map_err(|_| {
                io::Error::new(io::ErrorKind::InvalidData, "invalid configuration version")
            })?
        {
            content.text = text.into();
        }
        Ok(Some(content))
    }

    /// A version to go back to.
    pub fn past(&self, profile: &str, id: u64) -> Result<Option<Past>, EngineError> {
        Ok(self.content(profile, id)?.map(|content| Past {
            profile: Some(profile.to_owned()),
            back: Back {
                config: (*content.config).clone(),
                managed: content.managed,
                text: Some(content.text),
                provider: content.provider,
                place: None,
                over: None,
            },
            base_dir: None,
        }))
    }

    /// A version as `config.get` shows it.
    pub fn view(&self, profile: &str, id: u64) -> io::Result<Option<ConfigView>> {
        Ok(self.content(profile, id)?.map(|content| {
            let mut view = history::view(&retained(id, profile, &content).entry);
            self.lay(&mut view, &content);
            view
        }))
    }

    /// Shows how the rules of `view`, of a generation whose file layer was
    /// this version, are laid out in it. Left out when it is gone.
    pub fn lay_out(&self, view: &mut ConfigView, profile: &str, id: u64) {
        if let Ok(Some(content)) = self.content(profile, id) {
            self.lay(view, &content);
        }
    }
    fn lay(&self, view: &mut ConfigView, content: &Content) {
        (view.rule_blocks, view.rule_comments) =
            layers::rule_layout(&content.text, &view.overlays, &view.config, self.registry);
    }

    /// Keeps what the file holds by now as a version after `after`, unless
    /// it is what the last version has. Returns the version it is.
    pub fn record(
        &self,
        profile: &str,
        after: u64,
        file: &FileLayer,
        made: Made,
    ) -> io::Result<Option<Recorded>> {
        let Some(text) = &file.text else {
            return Ok(None);
        };
        if self.blocked(profile) {
            return Ok(None);
        }
        let mut index = self.index(profile)?;
        let mark = (
            digest(text),
            file.managed.as_ref().and_then(|m| m.accepted_sections()),
        );
        let same = |old: &Mark| (old.text, old.provided) == mark;
        if let Some(last) = index.last()
            && same(last)
        {
            return Ok(Some(Recorded {
                id: last.entry.generation,
                rule_notes: Vec::new(),
            }));
        }
        let last = index.last().map_or(0, |mark| mark.entry.generation);
        let dir = self.dir.join(profile);
        let mut id = after.max(last);
        // The index may be missing or a crash may have left the last write
        // between the content and its index. Never reuse an occupied number.
        loop {
            id = id
                .checked_add(1)
                .ok_or_else(|| io::Error::other("no version left"))?;
            if !dir.join(id.to_string()).try_exists()? {
                break;
            }
        }
        let content = Content {
            text: text.clone(),
            config: file.config.shared_value(),
            managed: file.managed.as_ref().map(crate::managed::Entry::revision),
            provider: file.managed.as_ref().and_then(|m| m.accepted_text()),
        };
        let restored = (made.source == Some(HistorySource::Rollback))
            .then(|| index.iter().rfind(|old| same(old)))
            .flatten()
            .map(|old| old.entry.generation);
        let mut next = retained(id, profile, &content);
        next.entry.applied_at_ms = now_ms();
        next.entry.source = made.source;
        next.entry.actor = made.actor;
        next.entry.account = made.account;
        next.entry.from_device = made.from_device;
        next.entry.brought = made.brought;
        let before = match last {
            0 => None,
            last => self.content(profile, last).ok().flatten(),
        }
        .map(|previous| {
            next.entry.rule_notes = rule_notes(&previous, &content);
            retained(last, profile, &previous)
        });
        next.entry.diff = self.changes(before.as_ref(), &file.config);
        history::describe(before.as_ref(), &mut next);
        let pair: Vec<_> = before.iter().chain([&next]).map(|r| &r.entry).collect();
        let entry = history::list(&pair).pop().expect("the new version");
        index.push(Mark {
            entry: HistoryEntry { restored, ..entry },
            text: mark.0,
            provided: mark.1,
            follows: file.managed.is_some(),
            source: file
                .managed
                .as_ref()
                .map(|m| m.source().download.url.clone()),
        });
        fs::create_dir_all(&dir)?;
        let bytes = serde_json::to_vec(&content)?;
        write_private(
            &dir.join(id.to_string()),
            &miniz_oxide::deflate::compress_to_vec(&bytes, LEVEL),
        )?;
        let dropped = prune(&mut index, self.limit);
        write_private(&dir.join(INDEX), &serde_json::to_vec(&index)?)?;
        for id in dropped {
            let _ = fs::remove_file(dir.join(id.to_string()));
        }
        Ok(Some(Recorded {
            id,
            rule_notes: next.entry.rule_notes,
        }))
    }

    fn changes(&self, before: Option<&Retained>, config: &Config) -> rivulet_config::Plan {
        let Some(before) = before else {
            return crate::apply::initial_plan(config);
        };
        let text = before.entry.snapshot.config.to_string();
        // One this version no longer accepts shows no itemized change; the
        // configuration is named as changed.
        match parse_config_with_device(&text, &config.device().to_string(), self.registry) {
            Ok(before) => rivulet_config::diff(&before, config),
            Err(_) => rivulet_config::diff(config, config),
        }
    }

    /// The configuration `old` is called `new`, or is gone.
    pub fn moved(&self, old: &str, new: Option<&str>) -> io::Result<()> {
        match new {
            Some(new) => self.renamed(old, new),
            None => self.removed(old),
        }
    }

    fn renamed(&self, old: &str, new: &str) -> io::Result<()> {
        self.removed(new)?;
        match fs::rename(self.dir.join(old), self.dir.join(new)) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            result => result,
        }
    }

    fn removed(&self, profile: &str) -> io::Result<()> {
        match fs::remove_dir_all(self.dir.join(profile)) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            result => result,
        }
    }
}

/// Compare the comments where they are written. A new block can change
/// which rule owns an existing heading without changing its words. Match
/// headings by their first rule, footers by their last, and inline comments
/// separately so that those changes of ownership are not counted twice.
fn rule_notes(before: &Content, after: &Content) -> Vec<HistoryRuleNote> {
    let Some(rules) = after.config["rules"].as_array() else {
        return Vec::new();
    };
    if rules.is_empty()
        || before.config["rules"] != after.config["rules"]
        || before.text == after.text
    {
        return Vec::new();
    }
    #[derive(PartialEq, Eq, PartialOrd, Ord)]
    enum Place {
        Above,
        Beside,
        Below,
    }
    let notes = |text: &str| {
        let layout = rivulet_config::rule_layout(text, rules)?;
        let mut notes = BTreeMap::new();
        for (i, block) in layout.blocks.iter().enumerate() {
            let first = block.first;
            let last = layout
                .blocks
                .get(i + 1)
                .map_or(rules.len(), |next| next.first)
                - 1;
            if let Some(title) = &block.above {
                notes.insert((first, Place::Above), (title.clone(), first, last));
            }
            if let Some(footer) = &block.below {
                notes.insert((last, Place::Below), (footer.clone(), first, last));
            }
        }
        for comment in layout.comments {
            if let Some(text) = comment.beside {
                let i = comment.index;
                notes.insert((i, Place::Beside), (text, i, i));
            }
        }
        Some(notes)
    };
    let (Some(old), Some(new)) = (notes(&before.text), notes(&after.text)) else {
        return Vec::new();
    };
    let mut changes = std::collections::BTreeSet::new();
    for key in old.keys().chain(new.keys()) {
        let (was, now) = (old.get(key), new.get(key));
        if was.map(|v| &v.0) != now.map(|v| &v.0)
            && let Some((_, first, last)) = now.or(was)
        {
            changes.insert(HistoryRuleNote {
                first: *first as u64,
                last: *last as u64,
                below: first != last && key.1 == Place::Below,
            });
        }
    }
    changes.into_iter().take(HISTORY_NAMES).collect()
}

/// Leaves the newest `limit` versions, and the last that followed a
/// provider: going back to it is how a configuration follows again. Those a
/// paired device made go before any other but the newest. Returns those
/// dropped.
fn prune(index: &mut Vec<Mark>, limit: usize) -> Vec<u64> {
    let extra = index.len().saturating_sub(limit);
    let following = index.iter().rposition(|mark| mark.follows);
    let mut order: Vec<usize> = (0..index.len()).collect();
    let others = |at: usize| index[at].entry.from_device.is_none() || at + 1 == index.len();
    order.sort_by_key(|at| others(*at));
    order.truncate(extra);
    let mut at = 0;
    let mut dropped = Vec::new();
    index.retain(|mark| {
        let keep = !order.contains(&at) || Some(at) == following;
        at += 1;
        if !keep {
            dropped.push(mark.entry.generation);
        }
        keep
    });
    dropped
}

/// A version as the history compares and shows it.
fn retained(id: u64, profile: &str, content: &Content) -> Retained {
    Retained {
        entry: Revision {
            profile: Some(profile.to_owned()),
            conversion_report: None,
            rule_notes: Vec::new(),
            snapshot: Document {
                generation: id,
                config: content.config.clone(),
            },
            diff: rivulet_config::Plan::default(),
            applied_at_ms: 0,
            actor: None,
            account: None,
            from_device: None,
            base_dir: None,
            file_config: None,
            managed: content.managed.clone(),
            overlays: Vec::new(),
            brought: BTreeMap::new(),
            source: None,
            invalidated: Vec::new(),
            changed: Vec::new(),
        },
        version: Some(id),
        original: None,
        device: None,
        folded: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_damaged_index_cannot_reset_the_sequence_and_overwrite_a_version() {
        let dir = tempfile::tempdir().unwrap();
        let registry = Registry::new();
        let versions = Versions::new(dir.path(), &registry, 10);
        let text = r#"{"final":"direct"}"#;
        let config = parse_config_with_device(text, "{}", &registry).unwrap();
        let file = FileLayer::from_text(Arc::new(config), text);
        let profile = versions.dir.join("work");
        fs::create_dir_all(&profile).unwrap();
        fs::write(profile.join("1"), b"original").unwrap();
        fs::write(profile.join(INDEX), b"{").unwrap();
        assert!(versions.list("work").unwrap().is_empty());
        assert!(!profile.join(INDEX).exists());
        let saved = versions
            .record("work", 0, &file, Made::default())
            .unwrap()
            .unwrap();
        assert_eq!(saved.id, 2);
        assert_eq!(fs::read(profile.join("1")).unwrap(), b"original");
    }

    #[test]
    fn an_old_compressed_version_can_be_restored_without_replacing_the_original() {
        let dir = tempfile::tempdir().unwrap();
        let registry = Registry::new();
        let versions = Versions::new(dir.path(), &registry, 10);
        let path = versions.dir.join("work").join("1");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let text = r#"// old version
        {"subscriptions":[{"name":"s","type":"local","path":"list"}],
        "groups":[{"name":"g","subscriptions":["s"],"exclude":"slow"}],"final":"g"}"#;
        let content = serde_json::json!({"text":text,"config":rivulet_config::structure::document(text).unwrap()});
        let original =
            miniz_oxide::deflate::compress_to_vec(&serde_json::to_vec(&content).unwrap(), LEVEL);
        fs::write(&path, &original).unwrap();
        let past = versions.past("work", 1).unwrap().unwrap();
        let text = past.back.text.unwrap();
        assert!(text.contains("// old version"));
        let checked = parse_config_with_device(&text, "{}", &registry).unwrap();
        assert_eq!(checked.value(), &past.back.config);
        assert_eq!(
            past.back.config["groups"][0]["members"][0]["exclude"],
            "slow"
        );
        assert_eq!(fs::read(path).unwrap(), original);
    }
}
