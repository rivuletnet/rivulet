//! The followed configuration as this device keeps it: the last version
//! that came, its files, and how it joins what the profile here adds.
use super::{
    store::{Device, Left, Locked},
    wire::{Ask, AskError, CHUNK, Export, ExportFile, LONGEST_TEXT, Session},
};
use crate::{EngineError, layers::FileLayer, registry::Registry};
use rivulet_config::{
    Config, Diagnostic,
    follow::{Added, Cause, LeftOut, Merged, Source, files, merge, with_files},
    parse_config_with_device,
};
use rivulet_control::{
    ErrorCode, RpcError,
    types::{
        FollowAdded, FollowLeftOut, FollowLeftOutCause, FollowSource, FollowState, FollowStatus,
        FollowVersion, LinkProblem, LinkRole,
    },
};
use rivulet_core::reason::Reason;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, SystemTime},
};

/// The largest file that is followed.
pub(super) const LARGEST_FILE: u64 = 16 << 20;
/// Files of one configuration at most, and what they may add up to.
const MOST_FILES: usize = 64;
const LARGEST_SUM: u64 = 64 << 20;
/// What was written this recently stays even if nothing names it: another
/// process may be about to.
const RECENT: Duration = Duration::from_secs(3600);

/// One version, as the host sent it.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Saved {
    pub version: FollowVersion,
    pub text: String,
    /// The files it names, by where it names them.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub files: BTreeMap<String, StoredFile>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct StoredFile {
    pub name: String,
    pub sha256: String,
}
impl StoredFile {
    /// Kept by content, with the extension, which can mean something.
    fn path(&self, dir: &Path) -> PathBuf {
        let extension = Path::new(&self.name)
            .extension()
            .and_then(|e| e.to_str())
            .filter(|e| e.len() <= 8 && e.bytes().all(|b| b.is_ascii_alphanumeric()));
        let mut name = self.sha256.clone();
        if let Some(extension) = extension {
            name.push('.');
            name.push_str(extension);
        }
        dir.join("files").join(name)
    }
}

/// How the last check went.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(super) struct Check {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<FollowState>,
    /// When the host last answered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<LinkProblem>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refused: Option<FollowVersion>,
}

#[derive(Default, Serialize, Deserialize)]
struct Disk {
    #[serde(default = "crate::state::version_one")]
    version: u32,
    #[serde(default)]
    saved: Option<Arc<Saved>>,
    #[serde(default)]
    check: Check,
}

/// The file layer of a profile that follows.
#[derive(Clone)]
pub(crate) struct Entry {
    /// The profile's own file.
    pub local: Arc<Config>,
    /// `link/` in the state directory.
    dir: PathBuf,
    pub(super) saved: Option<Arc<Saved>>,
    pub(super) check: Check,
    /// The followed configuration in effect, without what is added here.
    theirs: Option<Arc<Value>>,
    left_out: Vec<LeftOut>,
}

impl std::fmt::Debug for Entry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Follow").finish_non_exhaustive()
    }
}

pub(super) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Where the versions of a source are kept.
fn disk_path(dir: &Path, source: &Source) -> PathBuf {
    let key = crate::remote::cache_key(
        source
            .device
            .bytes()
            .chain([0])
            .chain(source.profile.bytes()),
    );
    dir.join("follow").join(format!("{key}.json"))
}

fn read_copy(path: &Path) -> io::Result<Disk> {
    let disk: Disk = serde_json::from_slice(&fs::read(path)?)?;
    if disk.version != 1 {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!("unknown followed configuration format {}", disk.version),
        ));
    }
    Ok(disk)
}

fn read_disk(dir: &Path, source: &Source) -> io::Result<Disk> {
    match read_copy(&disk_path(dir, source)) {
        Ok(disk) => Ok(disk),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Disk::default()),
        Err(e) => Err(e),
    }
}

/// Avoid moving a concurrent writer's good copy. Check again under its lock.
pub(crate) fn prepare(
    state_dir: &Path,
    source: &Source,
    recovery: &mut crate::format::Recovery,
) -> io::Result<()> {
    let dir = state_dir.join("link");
    if read_disk(&dir, source).is_ok() {
        return Ok(());
    }
    let _locked = match Locked::new(&dir) {
        Ok(lock) => lock,
        Err(e) if recovery.takeover => return Err(e),
        Err(e) => {
            recovery.warnings.push((
                rivulet_control::types::LogLevel::Warn,
                format!(
                    "cannot lock {} to recover followed configuration: {e}",
                    dir.display()
                ),
            ));
            return Ok(());
        }
    };
    if let Err(e) = read_disk(&dir, source) {
        let message = recovery.aside(&disk_path(&dir, source), e)?;
        recovery
            .warnings
            .push((rivulet_control::types::LogLevel::Warn, message));
    }
    Ok(())
}

/// Keeps how the last check of a source went, and the version it brought;
/// without one, the version kept stays, whichever process wrote it.
pub(super) fn write_disk(
    dir: &Path,
    source: &Source,
    new: Option<Arc<Saved>>,
    check: Check,
) -> io::Result<()> {
    let _locked = Locked::new(dir)?;
    let previous = read_disk(dir, source).or_else(|e| -> io::Result<Disk> {
        let message = rivulet_core::fs::quarantine(&disk_path(dir, source), e)?;
        eprintln!("{message}");
        Ok(Disk::default())
    })?;
    let saved = new.or(previous.saved);
    let bytes = serde_json::to_vec(&Disk {
        version: 1,
        saved,
        check,
    })?;
    crate::remote::write_atomic_file(&disk_path(dir, source), &bytes)
}

/// The first thing wrong with a configuration, on one line.
pub(super) fn first(diagnostics: &[Diagnostic]) -> String {
    diagnostics.first().map_or_else(String::new, |d| {
        if d.path.is_empty() {
            d.message.clone()
        } else {
            format!("{}: {}", d.path, d.message)
        }
    })
}

/// What a version amounts to on this device, with the additions of `local`.
pub(super) fn resolve(
    saved: &Saved,
    dir: &Path,
    local: &Value,
    device: &str,
    factories: &Registry,
) -> Result<Merged, Vec<Diagnostic>> {
    let mut here = saved
        .files
        .iter()
        .map(|(pointer, file)| {
            let path = file.path(dir).to_string_lossy().into_owned();
            (pointer.clone(), path)
        })
        .collect();
    use rivulet_config::structure::prerelease;
    let upgraded = prerelease::upgrade(&saved.text, prerelease::profile)?;
    let text = with_files(upgraded.as_deref().unwrap_or(&saved.text), &here)?;
    let (text, skipped) =
        rivulet_config::follow::provider_nodes(&text, local, factories, &mut here)?;
    let base = parse_config_with_device(&text, device, factories)?;
    let refuse = |pointer: &str, message: String| {
        Err(vec![rivulet_config::diagnostic_at(
            Some(&text),
            pointer,
            message,
        )])
    };
    if base.awaits_source() {
        return refuse("", "expected a configuration with its routing".into());
    }
    // A path the host did not send a file for would be one of this device's.
    for (pointer, path) in files(&base) {
        if here.get(&pointer) != Some(&path) {
            return refuse(&pointer, format!("the file '{path}' did not come along"));
        }
    }
    let mut merged = merge(base, local, factories)?;
    merged.left_out.extend(skipped);
    Ok(merged)
}

impl Entry {
    /// The layer of the profile `local`, with the last version kept of what
    /// it follows. `old` is the one in effect until now.
    pub fn load(local: Arc<Config>, old: Option<&Self>, state_dir: &Path) -> Self {
        let source = local.follow().expect("a following profile");
        if let Some(old) = old.filter(|old| old.source() == source) {
            return Self {
                local,
                ..old.clone()
            };
        }
        let dir = state_dir.join("link");
        let Disk { saved, check, .. } = read_disk(&dir, source).unwrap_or_default();
        Self {
            local,
            dir,
            saved,
            check,
            theirs: None,
            left_out: Vec::new(),
        }
    }

    pub fn source(&self) -> &Source {
        self.local.follow().expect("a following profile")
    }

    /// Whether no version has come yet.
    pub fn pending(&self) -> bool {
        self.saved.is_none()
    }

    /// The version kept, for its text with the comments of its author.
    pub fn saved(&self) -> Option<Arc<Saved>> {
        self.saved.clone()
    }

    /// The followed configuration, as changes to it are judged by.
    pub fn theirs(&self) -> Value {
        self.theirs
            .as_deref()
            .cloned()
            .unwrap_or_else(|| serde_json::json!({}))
    }

    /// The version kept cannot be used by this kernel.
    pub fn unusable(&mut self, error: &EngineError) {
        self.saved = None;
        self.theirs = None;
        self.left_out.clear();
        let error = match error {
            EngineError::Invalid(diagnostics) => first(diagnostics),
            error => error.to_string(),
        };
        self.check.problem = Some(invalid(error));
    }

    /// Keeps the version in effect, which just came.
    pub fn save(&self) -> io::Result<()> {
        write_disk(
            &self.dir,
            self.source(),
            self.saved.clone(),
            self.check.clone(),
        )
    }

    /// Keeps how the last check went.
    pub(super) fn save_check(&self) -> io::Result<()> {
        write_disk(&self.dir, self.source(), None, self.check.clone())
    }

    pub(super) fn with(&self, saved: Arc<Saved>, check: Check) -> Self {
        Self {
            saved: Some(saved),
            check,
            ..self.clone()
        }
    }

    /// Additions without effect that had one in `before`, or that are new.
    pub fn newly_left_out(&self, before: Option<&Self>) -> Vec<Diagnostic> {
        self.left_out
            .iter()
            .filter(|left| before.is_none_or(|before| !before.left_out.contains(left)))
            .map(|left| {
                let section = left.kind.section().key();
                let name = &left.name;
                let message = match left.cause {
                    Cause::NameTaken => {
                        format!("the followed configuration already uses the name '{name}'")
                    }
                    Cause::GroupGone => format!(
                        "the followed configuration has no group '{}' for '{name}' to join",
                        left.group.as_deref().unwrap_or_default()
                    ),
                    Cause::Invalid => format!(
                        "'{name}' does not work with the followed configuration: {}",
                        left.error.as_deref().unwrap_or_default()
                    ),
                };
                rivulet_config::diagnostic_at(None, &format!("/{section}"), message)
            })
            .collect()
    }

    /// The configuration in effect as an ordinary file: the host's text
    /// with the additions, its files copied beside `config_dir`'s own.
    pub fn as_ordinary(
        &self,
        config_dir: &Path,
        factories: &Registry,
    ) -> Result<String, EngineError> {
        let saved = self.saved.as_ref().ok_or_else(super::pending)?;
        let merged = self.merged(factories)?;
        let mut paths = BTreeMap::new();
        for (pointer, file) in &saved.files {
            let name = file.name.replace(['/', '\\', ':'], "_");
            let relative = format!("files/{}-{name}", &file.sha256[..8]);
            let to = config_dir.join(&relative);
            if !to.exists() {
                fs::create_dir_all(config_dir.join("files"))?;
                fs::copy(file.path(&self.dir), &to)?;
            }
            paths.insert(pointer.clone(), relative);
        }
        use rivulet_config::structure::prerelease;
        let upgraded =
            prerelease::upgrade(&saved.text, prerelease::profile).map_err(EngineError::Invalid)?;
        let text = with_files(upgraded.as_deref().unwrap_or(&saved.text), &paths)
            .map_err(EngineError::Invalid)?;
        let (text, _) = rivulet_config::follow::provider_nodes(
            &text,
            self.local.value(),
            factories,
            &mut paths,
        )
        .map_err(EngineError::Invalid)?;
        rivulet_config::edit_source(&text, &merged.added, factories).map_err(EngineError::Invalid)
    }

    fn merged(&self, factories: &Registry) -> Result<Merged, EngineError> {
        let saved = self.saved.as_ref().ok_or_else(super::pending)?;
        resolve(
            saved,
            &self.dir,
            self.local.value(),
            &self.local.device().to_string(),
            factories,
        )
        .map_err(EngineError::Invalid)
    }

    /// How following goes; `device` is the host if this device knows it.
    pub(super) fn status(&self, name: &str, device: Option<&Device>) -> FollowStatus {
        let source = self.source();
        let device_name = device.map(|device| device.called().to_owned());
        let state = match self.check.state {
            // Known at once, before the next check.
            _ if device.is_none_or(|device| device.left == Left::Unpaired) => FollowState::Unpaired,
            _ if self.saved.is_none() => FollowState::Waiting,
            // Paired again since.
            None | Some(FollowState::Unpaired) => FollowState::Unreachable,
            Some(state) => state,
        };
        let host = || device_name.clone().unwrap_or_else(|| source.device.clone());
        let problem = match state {
            FollowState::Current => None,
            FollowState::Unpaired => Some(LinkProblem {
                error: "the devices are not paired any more".into(),
                details: Some(Reason::link_removed(
                    host(),
                    super::role_name(LinkRole::Host),
                )),
            }),
            FollowState::Waiting => {
                let problem = self.check.problem.clone();
                Some(problem.unwrap_or_else(waiting_problem))
            }
            _ => {
                let problem = self.check.problem.clone();
                Some(problem.unwrap_or_else(|| super::problem(&super::Miss::Unreachable, &host())))
            }
        };
        FollowStatus {
            name: name.into(),
            source: FollowSource {
                device: source.device.clone(),
                device_name,
                profile: source.profile.clone(),
            },
            state,
            version: self.saved.as_ref().map(|saved| saved.version.clone()),
            checked_at_ms: self.check.at_ms,
            problem,
            refused: self
                .check
                .refused
                .clone()
                .filter(|_| state == FollowState::Refused),
            left_out: self.left_out.iter().map(wire).collect(),
        }
    }
}

fn waiting_problem() -> LinkProblem {
    LinkProblem {
        error: "no version has arrived yet".into(),
        details: Some(Reason::follow_pending()),
    }
}

fn wire(left: &LeftOut) -> FollowLeftOut {
    FollowLeftOut {
        kind: match left.kind {
            Added::Node => FollowAdded::Node,
            Added::Endpoint => FollowAdded::Endpoint,
            Added::Subscription => FollowAdded::Subscription,
        },
        name: left.name.clone(),
        group: left.group.clone(),
        cause: match left.cause {
            Cause::NameTaken => FollowLeftOutCause::NameTaken,
            Cause::GroupGone => FollowLeftOutCause::GroupGone,
            Cause::Invalid => FollowLeftOutCause::Invalid,
        },
    }
}

pub(super) fn invalid(error: String) -> LinkProblem {
    LinkProblem {
        error: format!("the configuration cannot be used on this device: {error}"),
        details: Some(Reason::follow_invalid(error)),
    }
}

impl FileLayer {
    /// The layer of a profile that follows, with the version `entry` keeps.
    pub fn with_follow(
        mut self,
        mut entry: Entry,
        factories: &Registry,
    ) -> Result<Self, EngineError> {
        self.config = if entry.pending() {
            entry.theirs = None;
            entry.left_out.clear();
            entry.local.clone()
        } else {
            let merged = entry.merged(factories)?;
            entry.theirs = Some(merged.theirs);
            entry.left_out = merged.left_out;
            Arc::new(merged.config)
        };
        self.follow = Some(entry);
        Ok(self)
    }
}

/// Why a version could not be had from the host.
#[derive(Debug)]
pub(super) struct Trouble {
    pub state: FollowState,
    pub problem: LinkProblem,
}
impl Trouble {
    fn refused(message: impl Into<String>) -> Self {
        Self {
            state: FollowState::Refused,
            problem: invalid(message.into()),
        }
    }
}

fn trouble(error: AskError, host: &str) -> Trouble {
    use rivulet_control::ReasonCode;
    match error {
        AskError::Lost | AskError::TooLarge => Trouble {
            state: FollowState::Unreachable,
            problem: super::problem(&super::Miss::Unreachable, host),
        },
        AskError::Refused(error) => Trouble {
            state: match error.reason_code {
                Some(ReasonCode::FollowProfileGone) => FollowState::Gone,
                Some(ReasonCode::FollowNotAllowed) => FollowState::NotAllowed,
                _ => FollowState::Refused,
            },
            problem: super::problem_of(error),
        },
    }
}

/// What the host answered.
pub(super) enum Fetched {
    /// It is still the version this device has.
    Same,
    New(Arc<Saved>),
}

fn read_export(export: serde_json::Value, host: &str) -> Result<Export, Trouble> {
    // Inspect the format even if a future export changes the other fields.
    if export["config_format"]
        .as_u64()
        .is_some_and(|format| format > u64::from(rivulet_config::structure::PROFILE_FORMAT))
    {
        return Err(Trouble {
            state: FollowState::Refused,
            problem: super::problem(&super::Miss::Version, host),
        });
    }
    let export: Export =
        serde_json::from_value(export).map_err(|_| Trouble::refused("unreadable answer"))?;
    if export.config_format == 0
        || !rivulet_config::valid_profile_name(&export.profile)
        || export.version.len() > 128
    {
        return Err(Trouble::refused("unreadable answer"));
    }
    Ok(export)
}

/// Asks the host for a profile, and for the files it names that are not
/// here yet. Also says what the profile is called there now.
pub(super) async fn fetch(
    session: &Arc<Session>,
    host: &str,
    profile: &str,
    have: Option<&str>,
    dir: &Path,
) -> Result<(String, Fetched), Trouble> {
    let ask = Ask::Follow {
        config_format: rivulet_config::structure::PROFILE_FORMAT,
        profile: profile.into(),
        have: have.map(str::to_owned),
    };
    let (export, text) = session.ask(ask).await.map_err(|e| trouble(e, host))?;
    let export = read_export(export, host)?;
    if export.unchanged && have == Some(export.version.as_str()) {
        return Ok((export.profile, Fetched::Same));
    }
    let text = String::from_utf8(text).map_err(|_| Trouble::refused("not UTF-8"))?;
    if text.len() > LONGEST_TEXT {
        return Err(Trouble::refused("too long"));
    }
    let mut sum = 0u64;
    let distinct: BTreeMap<&str, &ExportFile> = export
        .files
        .values()
        .map(|file| (file.sha256.as_str(), file))
        .collect();
    for file in distinct.values() {
        if file.size > LARGEST_FILE {
            return Err(Trouble {
                state: FollowState::Refused,
                problem: super::problem_of(too_large(&file.name)),
            });
        }
        sum = sum.saturating_add(file.size);
        let hash = file.sha256.len() == 64
            && file
                .sha256
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
        if !hash || file.name.is_empty() || file.name.len() > 255 {
            return Err(Trouble::refused("unreadable answer"));
        }
    }
    if export.files.len() > MOST_FILES || sum > LARGEST_SUM {
        return Err(Trouble::refused("it names too many files"));
    }
    let mut stored = BTreeMap::new();
    for (pointer, file) in &export.files {
        let here = StoredFile {
            name: file.name.clone(),
            sha256: file.sha256.clone(),
        };
        download(session, host, file, &here.path(dir)).await?;
        stored.insert(pointer.clone(), here);
    }
    let saved = Saved {
        version: FollowVersion {
            id: export.version,
            modified_at_ms: export.modified_at_ms,
            received_at_ms: crate::layers::now_ms(),
        },
        text,
        files: stored,
    };
    Ok((export.profile, Fetched::New(Arc::new(saved))))
}

async fn download(
    session: &Arc<Session>,
    host: &str,
    file: &ExportFile,
    path: &Path,
) -> Result<(), Trouble> {
    if fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() == file.size) {
        // Wanted again: a sweep just now must not take it.
        let touch = fs::File::options().write(true).open(path);
        if touch.is_ok_and(|file| file.set_modified(SystemTime::now()).is_ok()) {
            return Ok(());
        }
    }
    let io = |e: io::Error| Trouble::refused(format!("cannot keep '{}': {e}", file.name));
    let dir = path.parent().expect("files directory");
    fs::create_dir_all(dir).map_err(io)?;
    let mut staged = tempfile::NamedTempFile::new_in(dir).map_err(io)?;
    let mut hash = rivulet_tls::crypto::Sha256::new();
    let mut offset = 0;
    while offset < file.size {
        let ask = Ask::File {
            sha256: file.sha256.clone(),
            offset,
        };
        let (_, piece) = session.ask(ask).await.map_err(|e| trouble(e, host))?;
        if piece.is_empty() || piece.len() > CHUNK || offset + piece.len() as u64 > file.size {
            return Err(Trouble::refused("unreadable answer"));
        }
        offset += piece.len() as u64;
        hash.update(&piece);
        staged.write_all(&piece).map_err(io)?;
    }
    if hex(&hash.finish()) != file.sha256 {
        return Err(Trouble::refused(format!(
            "'{}' did not arrive as it was",
            file.name
        )));
    }
    staged.persist(path).map_err(|e| io(e.error))?;
    Ok(())
}

pub(super) fn too_large(path: &str) -> RpcError {
    RpcError::new(
        ErrorCode::InvalidParams,
        format!("the file '{path}' is larger than {LARGEST_FILE} bytes"),
    )
    .with_reason(Reason::follow_file_too_large(path.into(), LARGEST_FILE))
}

/// Whether anything was ever followed here.
pub(super) fn any(state_dir: &Path) -> bool {
    state_dir.join("link/follow").exists()
}

/// Deletes the versions no profile of `sources` follows, and the files that
/// neither a version left nor the one in use names.
pub(super) fn sweep(
    state_dir: &Path,
    sources: &[Source],
    in_use: Option<&Saved>,
    mut warn: impl FnMut(String),
) {
    let dir = state_dir.join("link");
    let Ok(_locked) = Locked::new(&dir) else {
        return;
    };
    let kept: BTreeSet<_> = sources.iter().map(|s| disk_path(&dir, s)).collect();
    let mut named = BTreeSet::new();
    let mut name = |saved: &Saved| named.extend(saved.files.values().map(|file| file.path(&dir)));
    in_use.into_iter().for_each(&mut name);
    let recent = |path: &Path| {
        let modified = fs::metadata(path).and_then(|meta| meta.modified());
        modified.is_ok_and(|at| at.elapsed().map_or(true, |age| age < RECENT))
    };
    let entries = |sub: &str| {
        fs::read_dir(dir.join(sub))
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path())
    };
    for path in entries("follow") {
        if path.extension().is_none_or(|ext| ext != "json") {
            continue;
        }
        if !kept.contains(&path) && !recent(&path) {
            let _ = fs::remove_file(path);
            continue;
        }
        let disk = match read_copy(&path) {
            Ok(disk) => disk,
            Err(e) => {
                let message =
                    rivulet_core::fs::quarantine(&path, e).unwrap_or_else(|e| e.to_string());
                warn(message);
                continue;
            }
        };
        if let Some(saved) = disk.saved {
            name(&saved);
        }
    }
    for path in entries("files") {
        if !named.contains(&path) && !recent(&path) {
            let _ = fs::remove_file(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn follow_detects_a_newer_format_even_when_the_export_itself_changed() {
        let old = json!({"profile":"a","version":"hash"});
        assert_eq!(read_export(old, "desk").unwrap().config_format, 1);
        let future = json!({"config_format":rivulet_config::structure::PROFILE_FORMAT + 1});
        let trouble = read_export(future, "desk").unwrap_err();
        assert_eq!(trouble.state, FollowState::Refused);
        assert_eq!(
            trouble.problem.details.unwrap().code,
            rivulet_control::ReasonCode::LinkVersion
        );
    }

    #[test]
    fn a_saved_host_profile_and_local_subscription_keep_their_own_filters() {
        let dir = tempfile::tempdir().unwrap();
        let local = json!({"follow":{"device":"x","profile":"work"},
            "subscriptions":[{"name":"local","type":"local","path":"nodes"}],
            "groups":[{"name":"g","members":[{"subscription":"local","include":"here"}]}]});
        let saved = Saved {
            version: FollowVersion {id:"1".into(), modified_at_ms:None,received_at_ms:0},
            text: json!({"subscriptions":[{"name":"remote","type":"remote","url":"https://example.org/feed"}],
                "groups":[{"name":"g","subscriptions":["remote"],"exclude":"slow"}],"final":"g"}).to_string(),
            files: Default::default(),
        };
        let result = resolve(&saved, dir.path(), &local, "{}", &Registry::new()).unwrap();
        assert_eq!(
            result.config.value()["groups"][0]["members"],
            json!([
            {"subscription":"remote","exclude":"slow"},{"subscription":"local","include":"here"}])
        );
    }

    /// A host decides the routing, but not what of this device it reads or
    /// opens.
    #[test]
    fn a_host_cannot_reach_into_this_device() {
        let dir = tempfile::tempdir().unwrap();
        let local = json!({"follow": {"device": "x", "profile": "默认"}});
        let refused = |config: Value| {
            let saved = Saved {
                version: FollowVersion {
                    id: "1".into(),
                    modified_at_ms: None,
                    received_at_ms: 0,
                },
                text: config.to_string(),
                files: BTreeMap::new(),
            };
            match resolve(&saved, dir.path(), &local, "{}", &Registry::new()) {
                Ok(_) => panic!("accepted {config}"),
                Err(errors) => first(&errors),
            }
        };
        let file = |path: &str| {
            json!({
                "rule_sets": [{"name": "x", "type": "local", "format": "surge-domain", "path": path}],
                "rules": [{"rule_set": "x", "to": "block"}],
                "final": "direct",
            })
        };
        for path in ["/etc/passwd", "../device.jsonc", "link/key.pem"] {
            let why = refused(file(path));
            assert!(why.contains("did not come along"), "{why}");
        }
        // Nor to follow something else, or to listen here.
        let other = json!({"follow": {"device": "y", "profile": "默认"}});
        let why = refused(other);
        assert!(why.contains("its routing"), "{why}");
        refused(json!({"inbounds": [{"type": "mixed", "listen_port": 1080}], "final": "direct"}));
        refused(json!({"tun": {}, "final": "direct"}));
    }

    #[tokio::test]
    async fn unreadable_follow_starts_pending_and_can_fetch_again() {
        let root = tempfile::tempdir().unwrap();
        let state = root.path();
        let dir = state.join("link");
        let source = Source {
            device: "x".into(),
            profile: "work".into(),
        };
        let path = disk_path(&dir, &source);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let contents = r#"{"version":99,"check":{}}"#;
        fs::write(&path, contents).unwrap();
        let config = r#"{"follow":{"device":"x","profile":"work"}}"#;
        let engine = crate::Engine::start(
            Registry::new(),
            crate::EngineOptions::new(state, state),
            config,
        )
        .await
        .unwrap();
        let backup = fs::read_dir(path.parent().unwrap())
            .unwrap()
            .flatten()
            .find(|e| e.file_name().to_string_lossy().contains(".unreadable-"))
            .unwrap()
            .path();
        assert_eq!(fs::read_to_string(&backup).unwrap(), contents);
        write_disk(&dir, &source, None, Check::default()).unwrap();
        assert!(read_disk(&dir, &source).unwrap().saved.is_none());
        engine.shutdown();
    }

    #[test]
    fn a_check_without_content_must_not_discard_an_unreadable_copy() {
        let state = tempfile::tempdir().unwrap();
        let dir = state.path().join("link");
        let source = Source {
            device: "sample".into(),
            profile: "work".into(),
        };
        let path = disk_path(&dir, &source);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, b"{").unwrap();
        let attachment = dir.join("files/sample");
        fs::create_dir_all(attachment.parent().unwrap()).unwrap();
        fs::write(&attachment, b"example").unwrap();
        fs::File::options()
            .write(true)
            .open(&attachment)
            .unwrap()
            .set_modified(SystemTime::now() - RECENT * 2)
            .unwrap();
        write_disk(&dir, &source, None, Check::default()).unwrap();
        let backup = fs::read_dir(dir.join("follow"))
            .unwrap()
            .flatten()
            .find(|e| e.path() != path)
            .unwrap()
            .path();
        fs::File::options()
            .write(true)
            .open(&backup)
            .unwrap()
            .set_modified(SystemTime::now() - RECENT * 2)
            .unwrap();
        sweep(state.path(), &[source], None, |_| panic!());
        assert_eq!(fs::read(backup).unwrap(), b"{");
        assert!(!attachment.exists());
    }

    /// The App has downloaded a version whose profile is not written yet, or
    /// a newer one of what the kernel has in use.
    #[test]
    fn a_sweep_leaves_what_another_process_just_wrote() {
        let state = tempfile::tempdir().unwrap();
        let dir = state.path().join("link");
        let source = |profile: &str| Source {
            device: "x".into(),
            profile: profile.into(),
        };
        let saved = |file: &str| {
            let stored = StoredFile {
                name: "list.txt".into(),
                sha256: file.into(),
            };
            let path = stored.path(&dir);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, file).unwrap();
            let saved = Saved {
                version: FollowVersion {
                    id: file.into(),
                    modified_at_ms: None,
                    received_at_ms: 0,
                },
                text: "{}".into(),
                files: [("/rule_sets/0/path".into(), stored)].into(),
            };
            (Arc::new(saved), path)
        };
        let age = |path: &Path| {
            let file = fs::File::options().write(true).open(path).unwrap();
            file.set_modified(SystemTime::now() - RECENT * 2).unwrap();
        };
        let (used, used_file) = saved("used");
        let (newer, newer_file) = saved("newer");
        let (other, other_file) = saved("other");
        write_disk(&dir, &source("a"), Some(newer), Check::default()).unwrap();
        write_disk(&dir, &source("b"), Some(other), Check::default()).unwrap();
        // How a check went does not bring back an older version.
        write_disk(&dir, &source("a"), None, Check::default()).unwrap();
        let kept = || {
            read_disk(&dir, &source("a"))
                .unwrap()
                .saved
                .unwrap()
                .version
                .id
                .clone()
        };
        assert_eq!(kept(), "newer");

        age(&used_file);
        sweep(state.path(), &[source("a")], Some(&used), |_| panic!());
        assert!(used_file.exists() && newer_file.exists() && other_file.exists());
        assert!(read_disk(&dir, &source("b")).unwrap().saved.is_some());
        for path in [&newer_file, &other_file, &disk_path(&dir, &source("b"))] {
            age(path);
        }
        sweep(state.path(), &[source("a")], None, |_| panic!());
        assert!(newer_file.exists() && !used_file.exists() && !other_file.exists());
        assert!(read_disk(&dir, &source("b")).unwrap().saved.is_none());
    }
}
