//! Configuration files beside the startup file and their durable selection.
pub(crate) mod conversion;
mod others;
mod stored;
use crate::{
    Engine, EngineError,
    apply::ControlState,
    download::Road,
    engine::{ControlGuard, Inner},
    layers::{self, Back, Edit, FileLayer, Layers, Proposal},
    versions::Made,
};
pub(crate) use others::Others;
use rivulet_config::{import::own_parts, parse_config, valid_profile_name};
use rivulet_control::{Event, types::*};
use rivulet_core::{reason::Reason, tag::Tag};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::Arc,
    time::UNIX_EPOCH,
};
pub(crate) use stored::{Provided, Stored, Wish, download, nodes_updated, one_source, updated};

/// A change to a configuration that is not in use.
pub(crate) struct Change<'a> {
    pub edit: Edit<'a>,
    pub base_path: Option<&'a str>,
    pub base_sha256: Option<&'a str>,
    pub base_generation: Option<u64>,
    pub source: HistorySource,
    pub actor: crate::apply::Actor,
}

/// Where to go back to.
#[derive(Debug)]
pub(crate) struct Past {
    /// The configuration it was; none in memory.
    pub profile: Option<String>,
    pub back: Back,
    /// Where relative paths started, when that is known.
    pub base_dir: Option<PathBuf>,
}

/// What the startup file is called until it has a name; no other
/// configuration can be called so.
pub(crate) const DEFAULT: &str = "默认";

/// The configuration an app's first use made.
#[derive(Serialize, Deserialize)]
struct FirstUse {
    name: String,
    digest: crate::managed::Digest,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Selection {
    pub name: String,
    /// Identifies overlays belonging to this activation, even after a crash.
    /// The startup file has none until something else was selected.
    pub epoch: Option<u64>,
    /// Legacy selection metadata, read during one-time conversion only.
    #[serde(default, skip_serializing)]
    pub capture: Option<serde_json::Value>,
}

const SELECTION_VERSION: u64 = 1;

pub(crate) enum StartupSelection {
    Anchor,
    Saved(Selection, PathBuf),
    /// The startup profile, with why the saved selection was not used.
    Fallback(rivulet_control::ConfigProblem),
}

fn fallback(
    cause: rivulet_control::ProfileFallbackCause,
    profile: Option<String>,
    error: Option<String>,
) -> StartupSelection {
    StartupSelection::Fallback(rivulet_control::ConfigProblem::ProfileFallback {
        cause,
        profile,
        error,
        remove_error: None,
    })
}

pub(crate) struct Catalog<'a> {
    anchor: &'a Path,
    dir: PathBuf,
    /// What the startup file is called.
    pub startup: String,
}

fn invalid(message: &str, reason: Reason) -> EngineError {
    EngineError::RequestFailure {
        message: message.into(),
        reason,
    }
}

fn name_ok(name: &str) -> Result<(), EngineError> {
    valid_profile_name(name).then_some(()).ok_or_else(|| {
        invalid(
            "invalid profile name",
            Reason::profile_invalid_name(name.into()),
        )
    })
}

fn inactive(name: &str, current: &str) -> Result<(), EngineError> {
    if name == current {
        return Err(invalid(
            "operation requires an inactive profile",
            Reason::profile_current(name.into()),
        ));
    }
    Ok(())
}

impl<'a> Catalog<'a> {
    pub(crate) fn new(anchor: &'a Path) -> Self {
        let parent = anchor
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        // Resolve aliases such as /etc on macOS once, then use the same
        // directory for ownership checks and all subsequent file operations.
        let parent = fs::canonicalize(parent).unwrap_or_else(|_| parent.to_owned());
        let mut catalog = Self {
            anchor,
            dir: parent.join("profiles"),
            startup: DEFAULT.into(),
        };
        if let Some(name) = catalog.given_name() {
            catalog.startup = name;
        }
        catalog
    }

    /// The name the startup file was given. Without it the file is called
    /// what it was before, which nothing else depends on.
    fn given_name(&self) -> Option<String> {
        let path = self.name_file();
        if !fs::symlink_metadata(&path).ok()?.is_file() {
            return None;
        }
        let name = fs::read_to_string(path).ok()?;
        valid_profile_name(&name).then_some(name)
    }

    fn check_dir(&self) -> io::Result<()> {
        if crate::os::writes_for_others() {
            for dir in [
                self.dir.parent().expect("configuration directory"),
                &self.dir,
            ] {
                if let Some(unsafe_dir) = layers::unsafe_config_dir(dir)? {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        layers::unsafe_dir_reason(&unsafe_dir),
                    ));
                }
            }
        }
        match fs::symlink_metadata(&self.dir) {
            Ok(m) if !m.is_dir() => {
                Err(io::Error::other("profiles must be a directory, not a link"))
            }
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }

    /// Where the selection is remembered.
    pub(crate) fn marker(&self) -> PathBuf {
        self.about_anchor("current")
    }

    /// Where the name of the startup file is, whose place is fixed.
    fn name_file(&self) -> PathBuf {
        self.about_anchor("name")
    }

    /// The configuration an app's first use made, as long as it is as it was
    /// made: changed or called something else, it is the user's.
    pub(crate) fn first_use(&self) -> Option<String> {
        let made = fs::read(self.about_anchor("first-use")).ok()?;
        let made: FirstUse = serde_json::from_slice(&made).ok()?;
        let path = self.existing(&made.name).ok()?;
        let text = fs::read_to_string(path).ok()?;
        (made.name != self.startup && crate::managed::digest(&text) == made.digest)
            .then_some(made.name)
    }

    /// Remembers what [`Self::first_use`] answers.
    pub(crate) fn made_in_first_use(&self, name: &str) -> Result<(), EngineError> {
        let made = FirstUse {
            name: name.into(),
            digest: crate::managed::digest(&fs::read_to_string(self.existing(name)?)?),
        };
        let made = serde_json::to_vec(&made).map_err(io::Error::from)?;
        crate::remote::write_atomic_file(&self.about_anchor("first-use"), &made)?;
        Ok(())
    }

    fn about_anchor(&self, what: &str) -> PathBuf {
        let key = crate::remote::cache_key(
            self.anchor
                .file_name()
                .unwrap_or_default()
                .as_encoded_bytes()
                .iter()
                .copied(),
        );
        self.dir.join(format!(".{what}-{key}"))
    }

    fn selection(&self) -> Result<StartupSelection, EngineError> {
        let path = self.marker();
        let unreadable = |message| {
            fallback(
                rivulet_control::ProfileFallbackCause::Unreadable,
                None,
                Some(message),
            )
        };
        match fs::symlink_metadata(&path) {
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                ) =>
            {
                return Ok(StartupSelection::Anchor);
            }
            Ok(m) if !m.is_file() => {
                return Ok(unreadable("invalid profile selection file".into()));
            }
            Err(e) => return Ok(unreadable(e.to_string())),
            Ok(_) => {}
        }
        self.check_dir()?;
        // Selection lives beside the portable profiles, outside state-format.
        // Check the version before decoding a possibly incompatible body:
        // preflight only reports the fallback, startup moves it aside.
        #[derive(Deserialize)]
        struct Header {
            version: u64,
        }
        let bytes = match fs::read(path) {
            Ok(bytes) => bytes,
            Err(e) => return Ok(unreadable(e.to_string())),
        };
        if let Ok(header) = serde_json::from_slice::<Header>(&bytes)
            && header.version != SELECTION_VERSION
        {
            return Ok(unreadable(format!(
                "unsupported profile selection format {}",
                header.version
            )));
        }
        let mut selected: Selection = match serde_json::from_slice(&bytes) {
            Ok(selected) => selected,
            Err(error) => return Ok(unreadable(error.to_string())),
        };
        if !valid_profile_name(&selected.name) {
            return Ok(fallback(
                rivulet_control::ProfileFallbackCause::InvalidName,
                None,
                None,
            ));
        }
        if selected.name == DEFAULT {
            selected.name.clone_from(&self.startup);
        }
        match self.existing(&selected.name) {
            Ok(path) => Ok(StartupSelection::Saved(selected, path)),
            Err(EngineError::NotFound(_)) => Ok(fallback(
                rivulet_control::ProfileFallbackCause::Missing,
                Some(selected.name),
                None,
            )),
            Err(error) => Err(error),
        }
    }

    /// Writes `text` as the new file `path` in the profiles directory, never over another.
    fn write_new(&self, path: &Path, text: &str) -> io::Result<()> {
        fs::create_dir_all(&self.dir)?;
        self.check_dir()?;
        let mut tmp = tempfile::NamedTempFile::new_in(&self.dir)?;
        tmp.write_all(text.as_bytes())?;
        tmp.as_file().sync_all()?;
        tmp.persist_noclobber(path).map_err(|e| e.error)?;
        Ok(())
    }

    fn save(&self, selection: &Selection) -> io::Result<()> {
        self.check_dir()?;
        if let StartupSelection::Fallback(rivulet_control::ConfigProblem::ProfileFallback {
            cause: rivulet_control::ProfileFallbackCause::Unreadable,
            error,
            ..
        }) = self.selection().map_err(io::Error::other)?
        {
            let message = rivulet_core::fs::quarantine(&self.marker(), error.unwrap_or_default())?;
            eprintln!("{message}");
        }
        let mut selection = selection.clone();
        // It stays selected whatever becomes of its name.
        if selection.name == self.startup {
            selection.name = DEFAULT.into();
        }
        #[derive(Serialize)]
        struct Marker {
            version: u64,
            #[serde(flatten)]
            selected: Selection,
        }
        let marker = Marker {
            version: SELECTION_VERSION,
            selected: selection,
        };
        write_readable(&self.marker(), &serde_json::to_vec(&marker)?)
    }

    pub(crate) fn path(&self, name: &str) -> PathBuf {
        if name == self.startup {
            self.anchor.into()
        } else {
            self.dir.join(format!("{name}.jsonc"))
        }
    }

    pub(crate) fn names(&self) -> io::Result<Vec<String>> {
        self.check_dir()?;
        let mut names = vec![self.startup.clone()];
        let entries = match fs::read_dir(&self.dir) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(names),
            result => result?,
        };
        for entry in entries {
            let entry = entry?;
            let file = entry.file_name();
            if entry.file_type()?.is_file()
                && let Some(name) = file.to_str().and_then(|f| f.strip_suffix(".jsonc"))
                && name != DEFAULT
                && name != self.startup
                && valid_profile_name(name)
            {
                names.push(name.into());
            }
        }
        names[1..].sort();
        Ok(names)
    }

    /// The names there are to choose from while `current` is in use. The
    /// startup file is none of them as long as it only holds the place, or is
    /// not there.
    pub(crate) fn listed(&self, current: &str) -> io::Result<Vec<String>> {
        let mut names = self.names()?;
        if current != self.startup && self.startup == DEFAULT && self.anchor_is_blank() {
            names.remove(0);
        }
        Ok(names)
    }

    fn anchor_is_blank(&self) -> bool {
        match fs::metadata(self.anchor) {
            Ok(m) if m.len() == BLANK.len() as u64 => {
                fs::read(self.anchor).is_ok_and(|text| text == BLANK.as_bytes())
            }
            Ok(_) => false,
            Err(e) => e.kind() == io::ErrorKind::NotFound,
        }
    }

    pub(crate) fn existing(&self, name: &str) -> Result<PathBuf, EngineError> {
        name_ok(name)?;
        // Match the directory spelling, including on case-insensitive volumes.
        if name == self.startup {
            self.check_dir()?;
        } else if !self.names()?.iter().any(|n| n == name) {
            return Err(EngineError::NotFound(format!("profile {name}")));
        }
        Ok(self.path(name))
    }

    pub(crate) fn destination(&self, name: &str) -> Result<PathBuf, EngineError> {
        name_ok(name)?;
        self.check_dir()?;
        let taken = || {
            invalid(
                "profile already exists",
                Reason::profile_exists(name.into()),
            )
        };
        if name == self.startup {
            return Err(taken());
        }
        if name == DEFAULT {
            return Err(invalid(
                "this name is kept for the startup profile",
                Reason::profile_invalid_name(name.into()),
            ));
        }
        let path = self.path(name);
        match fs::symlink_metadata(&path) {
            Ok(_) => Err(taken()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(path),
            Err(e) => Err(EngineError::Io(e)),
        }
    }

    /// Gives a configuration its new name beside the old one, which stays
    /// usable until the new selection is durable. Returns the file under
    /// both, which is the same one for the startup profile.
    fn second_name(&self, req: &RenameProfile) -> Result<(PathBuf, PathBuf), EngineError> {
        let old = self.existing(&req.name)?;
        if req.name == self.startup {
            if req.new_name == DEFAULT && self.startup != DEFAULT {
                fs::remove_file(self.name_file())?;
            } else {
                self.destination(&req.new_name)?;
                write_readable(&self.name_file(), req.new_name.as_bytes())?;
            }
            return Ok((old.clone(), old));
        }
        let new = self.destination(&req.new_name)?;
        also_called(&old, &new)?;
        Ok((old, new))
    }

    /// Selects the configuration under its new name, whose file goes again
    /// if that fails.
    fn select_renamed(
        &self,
        mut selection: Selection,
        name: &str,
        path: &Path,
    ) -> Result<Selection, EngineError> {
        name.clone_into(&mut selection.name);
        if path == self.anchor {
            return Ok(selection);
        }
        if let Err(e) = self.save(&selection) {
            fs::remove_file(path)?;
            return Err(EngineError::Io(e));
        }
        Ok(selection)
    }

    /// Deletes the file of a configuration other than `current`. The startup
    /// file is emptied instead: a start always needs one to fall back to.
    fn remove(&self, name: &str, current: &str) -> Result<(), EngineError> {
        inactive(name, current)?;
        if name != self.startup {
            return Ok(fs::remove_file(self.existing(name)?)?);
        }
        self.check_dir()?;
        crate::remote::write_atomic_file(self.anchor, BLANK.as_bytes())?;
        match fs::remove_file(self.name_file()) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        }
    }

    fn current<'b>(&'b self, ctl: &'b ControlState) -> &'b str {
        match &ctl.layers.selection {
            Some(selection) if ctl.layers.path.as_deref() != Some(self.anchor) => &selection.name,
            _ => &self.startup,
        }
    }

    /// The startup file as selected before anything else was.
    pub(crate) fn unselected(&self) -> Selection {
        Selection {
            name: self.startup.clone(),
            epoch: None,
            capture: None,
        }
    }
}

/// Gives the file `old` the further name `new`, which nothing has: a link, or
/// a copy where an app may not make one, as on Android.
fn also_called(old: &Path, new: &Path) -> io::Result<()> {
    match fs::hard_link(old, new) {
        Err(e) if e.kind() != io::ErrorKind::AlreadyExists => copied(old, new),
        linked => linked,
    }
}

/// Writes what tells the configurations apart, which holds no secret: the app
/// lists them for the user while no kernel is there to ask.
fn write_readable(path: &Path, bytes: &[u8]) -> io::Result<()> {
    crate::remote::write_atomic_file(path, bytes)?;
    #[cfg(unix)]
    fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(0o644))?;
    Ok(())
}

/// Copies `old` to `new` with the time it changed.
fn copied(old: &Path, new: &Path) -> io::Result<()> {
    crate::remote::write_atomic_file(new, &fs::read(old)?)?;
    let modified = fs::metadata(old)?.modified()?;
    fs::File::options()
        .write(true)
        .open(new)?
        .set_modified(modified)
}

/// Removes what a rename leaves of the old name.
fn forget(old: &Path, new: &Path) -> io::Result<()> {
    if old == new {
        return Ok(());
    }
    fs::remove_file(old)
}

/// Resolve the selected file for an installation started with `anchor`.
/// An unusable selection resolves to the anchor. Startup clears the marker and
/// records the warning, so a preflight lookup cannot consume the warning.
pub fn selected_config_file(anchor: &Path) -> io::Result<PathBuf> {
    let catalog = Catalog::new(anchor);
    match catalog.selection() {
        Ok(StartupSelection::Saved(_, path)) => Ok(path),
        Ok(StartupSelection::Anchor | StartupSelection::Fallback(_)) => Ok(anchor.into()),
        Err(EngineError::Io(error)) => Err(error),
        Err(error) => Err(io::Error::other(error)),
    }
}

/// The name of the profile an installation started with `anchor` uses.
pub(crate) fn selected(anchor: &Path) -> Result<String, EngineError> {
    let cat = Catalog::new(anchor);
    Ok(match cat.selection()? {
        StartupSelection::Saved(selection, _) => selection.name,
        StartupSelection::Anchor | StartupSelection::Fallback(_) => cat.startup,
    })
}

/// The profiles of an installation started with `anchor`, that one first, as
/// `profile.list` names them; for when no engine runs on it.
pub fn profile_names(anchor: &Path) -> io::Result<Vec<String>> {
    let current = selected(anchor).map_err(|e| match e {
        EngineError::Io(e) => e,
        e => io::Error::other(e),
    })?;
    Catalog::new(anchor).listed(&current)
}

/// Adds `text` as the new profile `name` of an installation started with
/// `anchor` and chooses it for the next start: `profile.create` and
/// `profile.switch` for when no engine runs on it. The text must parse as a
/// profile; checks that need the network or the cache wait for the start.
/// The selection keeps the capture recorded before, or infers it from the
/// new configuration's TUN inbound.
pub fn create_selected_profile(
    anchor: &Path,
    name: &str,
    text: &str,
    registry: &crate::Registry,
) -> Result<(), EngineError> {
    parse_config(text, registry).map_err(EngineError::Invalid)?;
    add_offline(anchor, name, text, true)
}

/// Whether a new profile can have this name.
pub(crate) fn free_name(anchor: &Path, name: &str) -> Result<(), EngineError> {
    Catalog::new(anchor).destination(name).map(|_| ())
}

/// The profiles that follow another device's, with what each follows.
pub(crate) fn followed(
    anchor: &Path,
    registry: &crate::Registry,
) -> Result<Vec<(String, rivulet_config::follow::Source)>, EngineError> {
    let cat = Catalog::new(anchor);
    Ok(cat
        .names()?
        .into_iter()
        .filter_map(|name| {
            let text = fs::read_to_string(cat.path(&name)).ok()?;
            let source = parse_config(&text, registry).ok()?.follow()?.clone();
            Some((name, source))
        })
        .collect())
}

/// What holds the startup file's place on a device whose first profile was
/// added beside it, so that a start always has a file to fall back to.
const BLANK: &str = "{\n  \"final\": \"direct\"\n}\n";

/// Adds a profile whose text was checked, and with `select` chooses it for
/// the next start, while no engine runs. Without any other configuration it
/// is chosen in either case.
pub(crate) fn add_offline(
    anchor: &Path,
    name: &str,
    text: &str,
    select: bool,
) -> Result<(), EngineError> {
    let cat = Catalog::new(anchor);
    let path = cat.destination(name)?;
    cat.write_new(&path, text)?;
    chosen_offline(anchor, name, &path, select)
}

/// Chooses the new profile `name` at `path`, as [`add_offline`] does.
pub(crate) fn chosen_offline(
    anchor: &Path,
    name: &str,
    path: &Path,
    select: bool,
) -> Result<(), EngineError> {
    let first = !anchor.try_exists()?;
    if first {
        crate::remote::write_atomic_file(anchor, BLANK.as_bytes())?;
    }
    if !select && !first {
        return Ok(());
    }
    if let Err(e) = select_profile(anchor, name) {
        fs::remove_file(path)?;
        return Err(e);
    }
    Ok(())
}

/// Chooses the profile `name` of an installation started with `anchor` for
/// the next start: `profile.switch` for when no engine runs on it.
pub fn select_profile(anchor: &Path, name: &str) -> Result<(), EngineError> {
    let cat = Catalog::new(anchor);
    if cat.existing(name)? == selected_config_file(anchor)? {
        return Ok(());
    }
    // Overlays persisted for another activation carry another epoch and are
    // dropped at the start, as a switch drops them. Without the engine there
    // is no next generation to take; the clock gives an epoch no earlier
    // activation used.
    cat.save(&Selection {
        name: name.into(),
        epoch: Some(layers::now_ms()),
        capture: None,
    })?;
    Ok(())
}

/// Refuses to switch to a configuration that follows a device nothing has
/// arrived from yet: what is in use works; it would refuse all traffic.
pub(crate) fn arrived(file: &FileLayer) -> Result<(), EngineError> {
    if file.follow.is_some() && file.provider_pending() {
        return Err(EngineError::RequestFailure {
            message: "no version of what this configuration follows has arrived yet".into(),
            reason: Reason::follow_pending(),
        });
    }
    Ok(())
}

/// `profile.rename` for when no engine runs. Paired devices and the
/// histories are told by the caller.
pub(crate) fn rename_offline(anchor: &Path, req: &RenameProfile) -> Result<(), EngineError> {
    let cat = Catalog::new(anchor);
    let (old, new) = cat.second_name(req)?;
    if let StartupSelection::Saved(selection, _) = cat.selection()?
        && selection.name == req.name
    {
        cat.select_renamed(selection, &req.new_name, &new)?;
    }
    Ok(forget(&old, &new)?)
}

/// `profile.delete` for when no engine runs, as [`rename_offline`].
pub(crate) fn delete_offline(anchor: &Path, name: &str) -> Result<(), EngineError> {
    Catalog::new(anchor).remove(name, &selected(anchor)?)
}

pub(crate) fn load_selection(anchor: Option<&Path>) -> Result<StartupSelection, EngineError> {
    recover_selection(anchor, &mut crate::format::Recovery::default())
}

pub(crate) fn recover_selection(
    anchor: Option<&Path>,
    recovery: &mut crate::format::Recovery,
) -> Result<StartupSelection, EngineError> {
    let Some(anchor) = anchor else {
        return Ok(StartupSelection::Anchor);
    };
    let catalog = Catalog::new(anchor);
    let mut selection = catalog.selection()?;
    if let StartupSelection::Fallback(rivulet_control::ConfigProblem::ProfileFallback {
        cause,
        error,
        remove_error,
        ..
    }) = &mut selection
    {
        if *cause == rivulet_control::ProfileFallbackCause::Unreadable {
            *error = Some(recovery.aside(&catalog.marker(), error.take().unwrap_or_default())?);
        } else if let Err(e) = fs::remove_file(catalog.marker())
            && e.kind() != io::ErrorKind::NotFound
        {
            *remove_error = Some(e.to_string());
        }
    }
    Ok(selection)
}

pub(crate) fn save_selection(anchor: &Path, selected: &Selection) -> io::Result<()> {
    Catalog::new(anchor).save(selected)
}

/// The file of a configuration.
pub(crate) fn file_of(anchor: &Path, selection: Option<&Selection>) -> PathBuf {
    let catalog = Catalog::new(anchor);
    match selection.filter(|selection| selection.epoch.is_some()) {
        Some(selection) => catalog.path(&selection.name),
        None => anchor.to_owned(),
    }
}

/// Selects again what was before a change that is taken back.
pub(crate) fn restore_selection(anchor: &Path, before: Option<&Selection>) -> io::Result<()> {
    let catalog = Catalog::new(anchor);
    match before.filter(|selection| selection.epoch.is_some()) {
        Some(selection) => catalog.save(selection),
        None => match fs::remove_file(catalog.marker()) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        },
    }
}

/// A profile as another device gets it.
pub(crate) struct Exported {
    /// Its file, or what it amounts to when its routing comes from
    /// elsewhere.
    pub text: String,
    /// The local files it names, by where it names them.
    pub files: std::collections::BTreeMap<String, String>,
    /// Where relative paths start.
    pub base_dir: Option<PathBuf>,
    pub modified_at_ms: Option<u64>,
    /// The device it follows itself.
    pub follows: Option<String>,
}

fn modified_at_ms(path: &Path) -> Option<u64> {
    let modified = fs::metadata(path).and_then(|m| m.modified()).ok()?;
    let since = modified.duration_since(UNIX_EPOCH).ok()?;
    Some(since.as_millis() as u64)
}

impl Inner {
    fn catalog(&self) -> Result<Catalog<'_>, EngineError> {
        self.env
            .options
            .config_file
            .as_deref()
            .map(Catalog::new)
            .ok_or_else(|| EngineError::Unsupported("profiles require a configuration file".into()))
    }

    /// Every profile, whether it is in use and when it changed.
    pub(crate) async fn profile_rows(
        &self,
    ) -> Result<Vec<(String, bool, Option<u64>)>, EngineError> {
        let ctl = self.control.lock().await;
        let cat = self.catalog()?;
        Ok(cat
            .listed(cat.current(&ctl))?
            .into_iter()
            .map(|name| {
                let current = name == cat.current(&ctl);
                let modified = modified_at_ms(&cat.path(&name));
                (name, current, modified)
            })
            .collect())
    }

    /// What the profiles here follow.
    pub(crate) async fn followed_sources(
        &self,
    ) -> Result<Vec<rivulet_config::follow::Source>, EngineError> {
        self.catalog()?;
        let anchor = self.env.options.config_file.as_deref();
        let anchor = anchor.expect("checked by the catalog");
        let mut sources: Vec<_> = followed(anchor, &self.env.registry)?
            .into_iter()
            .map(|(_, source)| source)
            .collect();
        // The one in use stays whatever its file says by now.
        if let Some(entry) = &self.control.lock().await.layers.file.follow {
            sources.push(entry.source().clone());
        }
        Ok(sources)
    }

    /// A profile without its temporary modifications.
    pub(crate) async fn export_profile(&self, name: &str) -> Result<Exported, EngineError> {
        let ctl = self.control.lock().await;
        let cat = self.catalog()?;
        let path = cat.existing(name)?;
        let snapshot = self.snapshot.load_full();
        let (file, base_dir) = if name == cat.current(&ctl) {
            (ctl.layers.file.clone(), snapshot.base_dir.clone())
        } else {
            let text = fs::read_to_string(&path)?;
            let file = self.profile_file(&text).await?;
            (file, self.env.options.config_dir.clone())
        };
        drop(ctl);
        if file.provider_pending() {
            return Err(EngineError::RequestFailure {
                message: "its routing has not arrived yet".into(),
                reason: Reason::follow_pending(),
            });
        }
        let whole = file.managed.is_none() && file.follow.is_none();
        let text = match file.text.as_deref().filter(|_| whole) {
            Some(text) => text.to_owned(),
            None => serde_json::to_string_pretty(file.config.value()).map_err(io::Error::other)?,
        };
        Ok(Exported {
            text,
            files: rivulet_config::follow::files(&file.config),
            base_dir,
            modified_at_ms: modified_at_ms(&path),
            follows: file.follow.map(|entry| entry.source().device.clone()),
        })
    }

    async fn profile_file(&self, text: &str) -> Result<FileLayer, EngineError> {
        self.stored()?.read(text).await
    }

    /// The configurations as files, for those not in use.
    pub(crate) fn stored(&self) -> Result<Stored<'_>, EngineError> {
        let options = &self.env.options;
        Ok(Stored {
            catalog: self.catalog()?,
            state_dir: &options.state_dir,
            cache_dir: &options.cache_dir,
            base_dir: options.config_dir.as_deref(),
            registry: &self.env.registry,
            device: self.snapshot.load().config().device().to_string(),
            selected: None,
            memory_limit: options.memory_limit,
            rules_later: false,
            versions: self.versions(),
            running: self.snapshot.load().generation.0,
            failed: Box::new(|e| {
                self.save_failed(rivulet_control::StateStore::ConfigHistory, e);
            }),
        })
    }

    /// The configuration a request is about, unless it is the one in use.
    pub(crate) fn other(
        &self,
        ctl: &ControlState,
        name: Option<&str>,
    ) -> Result<Option<String>, EngineError> {
        let Some(name) = name else {
            return Ok(None);
        };
        let current = self.catalog()?.current(ctl) == name;
        Ok((!current).then(|| name.to_owned()))
    }

    /// Finds a retained generation, or a version of a configuration, to go
    /// back to.
    pub(crate) fn past(
        &self,
        ctl: &ControlState,
        profile: Option<&str>,
        generation: u64,
    ) -> Result<Past, EngineError> {
        let version = |name: Option<&str>, id| match name {
            Some(name) => self.versions().past(name, id),
            None => Ok(None),
        };
        let missing = || EngineError::NotFound(format!("generation {generation}"));
        if let Some(past) = version(profile, generation)? {
            return Ok(past);
        }
        let retained = ctl.history.iter().find_map(|h| {
            let was = h.as_generation(generation, profile)?;
            Some((h, was))
        });
        let current = ctl.layers.profile();
        let Some((retained, was)) = retained else {
            let current = current.filter(|_| profile.is_none());
            return version(current, generation)?.ok_or_else(missing);
        };
        let base_dir = retained.base_dir.as_deref().map(PathBuf::from);
        if let Some(id) = was.version
            && let Some(past) = version(was.profile.as_deref(), id)?
        {
            return Ok(Past { base_dir, ..past });
        }
        if current.is_some() && was.profile.is_none() {
            return Err(EngineError::InvalidRequest(format!(
                "it is not known which configuration generation {generation} was"
            )));
        }
        let file = retained
            .file_config
            .as_deref()
            .unwrap_or(&retained.snapshot.config);
        let (config, text) = if let Some(original) = &retained.original {
            use rivulet_config::structure::{convert, document, legacy, prerelease};
            if legacy(&document(original).map_err(|e| EngineError::Invalid(vec![e]))?) {
                (
                    convert(original, &self.env.registry)
                        .map_err(EngineError::Invalid)?
                        .config,
                    None,
                )
            } else {
                let text = prerelease::upgrade(original, prerelease::profile)
                    .map_err(EngineError::Invalid)?
                    .unwrap_or_else(|| original.clone());
                (file.clone(), Some(text.into()))
            }
        } else {
            (file.clone(), None)
        };
        Ok(Past {
            profile: was.profile,
            back: Back {
                config,
                managed: retained.managed.clone(),
                text,
                provider: None,
                place: None,
                over: None,
            },
            base_dir,
        })
    }

    /// The text of the file in use, for replacing it with a version from
    /// before: one that holds something else than the engine has seen is
    /// not lost to it.
    pub(crate) fn replaceable(&self, ctl: &ControlState) -> Result<Option<Arc<str>>, EngineError> {
        let (Some(path), Some(name)) = (&ctl.layers.path, ctl.layers.profile()) else {
            return Ok(None);
        };
        let held = fs::read_to_string(path)?;
        if ctl.layers.file.text.as_deref() != Some(&held) && !self.versions().holds(name, &held)? {
            return Err(EngineError::FileChanged(format!(
                "{} changed since it was last read; apply it first",
                path.display()
            )));
        }
        Ok(Some(held.into()))
    }

    /// Where a configuration that is not in use goes back to a version and
    /// is in use then, and what its file holds until then.
    pub(crate) async fn place(
        &self,
        name: &str,
        current: &crate::snapshot::Snapshot,
    ) -> Result<(Option<(Selection, PathBuf)>, Option<Arc<str>>), EngineError> {
        let stored = self.stored()?;
        let (before, readable) = stored.open_to_replace(name).await?;
        if before.file.follow.is_some() {
            return Err(EngineError::InvalidRequest(format!(
                "'{name}' follows another device's configuration; change it there"
            )));
        }
        if readable {
            stored.keep_version(name, &before.file, Made::default());
        }
        let selection = Selection {
            name: name.into(),
            epoch: Some(current.generation.next().ok_or(EngineError::Exhausted)?.0),
            capture: None,
        };
        let path = before.path.expect("a stored configuration");
        Ok((Some((selection, path)), before.file.text))
    }

    /// The configuration `old` is called `new`, or is gone; one that takes
    /// its name later is another.
    fn renamed_in_history(&self, ctl: &mut ControlState, old: &str, new: Option<&str>) {
        if let Err(e) = self.versions().moved(old, new) {
            self.save_failed(rivulet_control::StateStore::ConfigHistory, e);
        }
        if crate::history::renamed(&mut ctl.history, old, new) {
            self.save_history(ctl);
        }
    }

    /// What a configuration that is not in use downloads through: the one in
    /// use decides, as for everything else that leaves this device.
    fn profile_dialer(&self, tag: &Tag) -> Arc<crate::kernel::RequestDialer> {
        self.env
            .request_dialer("profile", tag, "download_route", None, None)
    }

    fn road_over<'a>(&'a self, dialer: &'a dyn rivulet_core::component::Dialer) -> Road<'a> {
        Road {
            dialer,
            tls: &self.http_tls,
            pool: &self.env.pool,
        }
    }

    /// `managed.update` of a configuration that is not in use, and what its
    /// schedule does, on a phone with `rules_later`.
    pub(crate) async fn update_other(
        &self,
        name: &str,
        rules_later: bool,
    ) -> Result<ManagedStatus, EngineError> {
        let entry = self.stored()?.provider(name).await?;
        let tag = Tag::new("managed").expect("static tag");
        let dialer = self.profile_dialer(&tag);
        let answer = entry.fetch(self.road_over(dialer.as_ref()), &tag).await;
        let ctl = self.control.lock().await;
        if self.catalog()?.current(&ctl) == name {
            return Err(stored::changed_meanwhile());
        }
        let stored = Stored {
            rules_later,
            ..self.stored()?
        };
        let status = stored.take_answer(name, &entry, answer).await?;
        self.publish(Event::ProfileListChanged(Empty {}));
        Ok(status)
    }

    /// `subscription.update` of a configuration that is not in use.
    pub(crate) async fn update_subscription_other(
        &self,
        name: &str,
        tag: &str,
    ) -> Result<SubscriptionStatus, EngineError> {
        let tag = Tag::new(tag).map_err(|e| EngineError::InvalidRequest(e.into()))?;
        let dialer = self.profile_dialer(&tag);
        let road = self.road_over(dialer.as_ref());
        let status = self.stored()?.update_subscription(name, &tag, road).await?;
        self.publish(Event::ProfileListChanged(Empty {}));
        Ok(status)
    }

    /// Changes the file of a configuration that is not in use. What runs
    /// stays as it is. Returns the version it is then.
    pub(crate) async fn change_other(
        &self,
        _ctl: &mut ControlState,
        name: &str,
        change: Change<'_>,
        guard: ControlGuard,
    ) -> Result<u64, EngineError> {
        let version = Box::pin(self.stored()?.change(name, change, guard)).await?;
        self.publish(Event::ProfileListChanged(Empty {}));
        self.others_changed();
        Ok(version)
    }
}

impl Engine {
    fn catalog(&self) -> Result<Catalog<'_>, EngineError> {
        self.inner.catalog()
    }

    pub(crate) async fn profile_destination(&self, name: &str) -> Result<(), EngineError> {
        let _ctl = self.inner.control.lock().await;
        self.catalog()?.destination(name).map(|_| ())
    }

    pub(crate) fn followed_profiles(
        &self,
    ) -> Result<Vec<(String, rivulet_config::follow::Source)>, EngineError> {
        match self.inner.env.options.config_file.as_deref() {
            Some(anchor) => followed(anchor, &self.inner.env.registry),
            None => Ok(Vec::new()),
        }
    }

    /// Adds a profile that follows, whose version is kept already.
    pub(crate) async fn add_followed(
        &self,
        name: &str,
        text: &str,
        guard: ControlGuard,
    ) -> Result<(), EngineError> {
        let _ctl = self.inner.control.lock().await;
        let cat = self.catalog()?;
        let path = cat.destination(name)?;
        let stored = self.inner.stored()?;
        let file = stored.read(text).await?;
        guard.check_config(&self.inner.snapshot.load().config, &file.config)?;
        stored.check(&file).await?;
        cat.write_new(&path, text)?;
        self.list_changed();
        Ok(())
    }

    /// How a profile of this name follows.
    pub(crate) async fn followed_entry(
        &self,
        name: &str,
    ) -> Result<crate::link::follow::Entry, EngineError> {
        let ctl = self.inner.control.lock().await;
        let cat = self.catalog()?;
        let path = cat.existing(name)?;
        let file = if name == cat.current(&ctl) {
            ctl.layers.file.clone()
        } else {
            self.profile_file(&fs::read_to_string(path)?).await?
        };
        file.follow.ok_or_else(|| {
            EngineError::InvalidRequest(format!("'{name}' does not follow another device"))
        })
    }

    /// Writes what a followed profile amounts to in place of what it
    /// follows.
    pub(crate) async fn unfollow(
        &self,
        name: &str,
        guard: ControlGuard,
    ) -> Result<(), EngineError> {
        let entry = self.followed_entry(name).await?;
        let inner = &self.inner;
        let mut ctl = inner.control.lock().await;
        let cat = self.catalog()?;
        let dir = inner.env.options.config_dir.clone().ok_or_else(|| {
            EngineError::Unsupported("profiles require a configuration directory".into())
        })?;
        cat.check_dir()?;
        let text = entry.as_ordinary(&dir, &inner.env.registry)?;
        if name == cat.current(&ctl) {
            let current = inner.snapshot.load_full();
            let proposal = inner
                .propose(&ctl, &current, layers::Edit::Unfollow(&text))
                .await?;
            guard.check(&current, &proposal)?;
            inner
                .commit(
                    &mut ctl,
                    proposal,
                    current.base_dir.clone(),
                    None,
                    crate::apply::Actor::requested(),
                    HistorySource::Takeover,
                )
                .await?;
            return Ok(());
        }
        let path = cat.existing(name)?;
        let original = fs::read_to_string(&path)?;
        let file = self.profile_file(&text).await?;
        guard.check_config(&inner.snapshot.load().config, &file.config)?;
        layers::replace_config_file(&path, &text, Some(&original))?;
        self.list_changed();
        Ok(())
    }

    fn list_changed(&self) {
        self.inner.publish(Event::ProfileListChanged(Empty {}));
        self.inner.others_changed();
    }

    /// A profile that was selected before, with its file as it is now; no
    /// name is the startup one.
    pub(crate) fn profile_again(
        &self,
        name: Option<&str>,
    ) -> Result<layers::Restored<'static>, EngineError> {
        let cat = self.catalog()?;
        let name = name.unwrap_or(&cat.startup);
        let path = cat.existing(name)?;
        let current = self.inner.snapshot.load();
        Ok(layers::Restored::Profile {
            text: fs::read_to_string(&path)?,
            path,
            selection: Selection {
                name: name.into(),
                epoch: Some(current.generation.next().ok_or(EngineError::Exhausted)?.0),
                capture: None,
            },
        })
    }

    pub(crate) fn current_changed(&self, name: &str) {
        self.inner
            .publish(Event::ProfileChanged(ProfileName { name: name.into() }));
        self.list_changed();
    }

    pub(crate) async fn profiles(&self) -> Result<Vec<ProfileInfo>, EngineError> {
        let ctl = self.inner.control.lock().await;
        let stored = self.inner.stored()?;
        let cat = &stored.catalog;
        let mut rows = Vec::new();
        for name in cat.listed(cat.current(&ctl))? {
            let current = name == cat.current(&ctl);
            let decision = || self.inner.env.kernel_decision("managed.download_route");
            let decision = current.then(decision).flatten();
            rows.push(
                stored
                    .info(&name, current, &self.inner.link, decision)
                    .await,
            );
        }
        Ok(rows)
    }

    pub(crate) async fn read_profile(&self, name: &str) -> Result<String, EngineError> {
        let _ctl = self.inner.control.lock().await;
        let cat = self.catalog()?;
        // The startup file may be where others can write: it was started all the same.
        let path = if name == cat.startup {
            cat.anchor.into()
        } else {
            cat.existing(name)?
        };
        fs::read_to_string(path).map_err(EngineError::Io)
    }

    async fn profile_file(&self, text: &str) -> Result<FileLayer, EngineError> {
        self.inner.profile_file(text).await
    }

    /// Creates a configuration, or updates the one there is from the same
    /// address, and with `select` switches to it.
    pub(crate) async fn create_profile(
        &self,
        req: NewProfile,
        guard: ControlGuard,
    ) -> Result<CreatedProfile, EngineError> {
        let inner = &self.inner;
        let stored = inner.stored()?;
        let cat = &stored.catalog;
        one_source(&req)?;
        let NewProfile {
            name,
            config,
            from,
            url,
            user_agent,
            select,
            first_use,
            actor,
            account,
        } = req;
        let earlier = first_use.then(|| cat.first_use()).flatten();
        if let Some(url) = &url {
            let current = {
                let ctl = inner.control.lock().await;
                cat.current(&ctl).to_owned()
            };
            if let Some((name, part)) = stored.at_address(url, user_agent.as_deref(), &current)? {
                self.update_profile(&name, name == current, &part).await?;
                if select {
                    let selection = ProfileSelection {
                        name: name.clone(),
                        actor,
                        account,
                    };
                    self.switch_profile(selection, guard).await?;
                }
                if let Some(earlier) = earlier.filter(|earlier| *earlier != name) {
                    let _ = self.delete_profile(&earlier).await;
                }
                return Ok(CreatedProfile {
                    name,
                    existing: true,
                });
            }
        }
        if let Some(name) = name.as_ref().filter(|_| !first_use) {
            // Before anything is downloaded.
            cat.destination(name)?;
        }
        let downloaded = match url {
            Some(url) => {
                let tag = Tag::new("new").expect("static tag");
                let dialer = inner.profile_dialer(&tag);
                let road = inner.road_over(dialer.as_ref());
                let own = {
                    let ctl = inner.control.lock().await;
                    own_parts(ctl.layers.file.local().value())
                };
                Some(download(road, &tag, url, user_agent, own, &inner.env.registry).await?)
            }
            None => None,
        };
        let ctl = inner.control.lock().await;
        let text = match (&downloaded, config) {
            (Some(_), _) => String::new(),
            (None, Some(text)) => {
                rivulet_config::control::restore_source(&text, &[ctl.layers.file.local().value()])
            }
            (None, None) => {
                let from = from.as_deref().unwrap_or(cat.current(&ctl));
                stored.copied(from).await?
            }
        };
        let wish = Wish::new(name, downloaded.as_ref(), first_use);
        let (name, file) = stored.new_file(&wish, downloaded, &text).await?;
        guard.check_config(&inner.snapshot.load().config, &file.config)?;
        let path = stored.add(&name, &file).await?;
        drop(ctl);
        if select {
            let selection = ProfileSelection {
                name: name.clone(),
                actor,
                account,
            };
            if let Err(e) = self.switch_profile(selection, guard).await {
                fs::remove_file(&path)?;
                return Err(e);
            }
        } else {
            self.list_changed();
        }
        let made = |name| CreatedProfile {
            name,
            existing: false,
        };
        if !first_use {
            return Ok(made(name));
        }
        // It is there and works; what is left of the earlier one is no
        // reason to say otherwise.
        if let Some(earlier) = earlier {
            let _ = self.delete_profile(&earlier).await;
        }
        let name = match stored.better_name(&wish, &name)? {
            Some(better) => {
                let rename = RenameProfile {
                    name: name.clone(),
                    new_name: better.clone(),
                };
                match self.rename_profile(rename).await {
                    Ok(()) => better,
                    Err(_) => name,
                }
            }
            None => name,
        };
        cat.made_in_first_use(&name)?;
        Ok(made(name))
    }

    /// Asks its provider for something new now.
    async fn update_profile(
        &self,
        name: &str,
        current: bool,
        part: &Provided,
    ) -> Result<(), EngineError> {
        let inner = &self.inner;
        match part {
            Provided::Whole => updated(&if current {
                inner.update_managed_now().await?
            } else {
                inner.update_other(name, false).await?
            }),
            Provided::Nodes(tag) => nodes_updated(&if current {
                inner.update_subscription_now(tag.as_str()).await?
            } else {
                inner.update_subscription_other(name, tag.as_str()).await?
            }),
        }
    }

    pub(crate) async fn write_profile(
        &self,
        req: WriteProfile,
        guard: ControlGuard,
    ) -> Result<(), EngineError> {
        let mut ctl = self.inner.control.lock().await;
        inactive(&req.name, self.catalog()?.current(&ctl))?;
        let change = Change {
            edit: Edit::WriteText(&req.config),
            base_path: None,
            base_sha256: req.base_sha256.as_deref(),
            base_generation: None,
            source: HistorySource::Write,
            actor: crate::apply::Actor::requested(),
        };
        self.inner
            .change_other(&mut ctl, &req.name, change, guard)
            .await?;
        Ok(())
    }

    pub(crate) async fn delete_profile(&self, name: &str) -> Result<(), EngineError> {
        let mut ctl = self.inner.control.lock().await;
        let cat = self.catalog()?;
        cat.remove(name, cat.current(&ctl))?;
        self.inner.renamed_in_history(&mut ctl, name, None);
        self.list_changed();
        drop(ctl);
        self.inner.link_sweep().await;
        Ok(())
    }

    pub(crate) async fn rename_profile(&self, req: RenameProfile) -> Result<(), EngineError> {
        let mut ctl = self.inner.control.lock().await;
        let cat = self.catalog()?;
        let (old, new) = cat.second_name(&req)?;
        self.inner.link.profile_renamed(&req.name, &req.new_name);
        if cat.current(&ctl) == req.name {
            let selection = ctl.layers.selection.clone().expect("a file's layers");
            ctl.layers.selection = Some(cat.select_renamed(selection, &req.new_name, &new)?);
            ctl.agents.renamed(&old, &new, &req.new_name);
            ctl.layers.path = Some(new.clone());
            let mut next = (*self.inner.snapshot.load_full()).clone();
            next.layers = Arc::new(ctl.layers.view());
            self.inner.snapshot.store(Arc::new(next));
            self.current_changed(&req.new_name);
        } else {
            ctl.agents.renamed(&old, &new, &req.new_name);
            self.list_changed();
        }
        forget(&old, &new)?;
        self.inner
            .renamed_in_history(&mut ctl, &req.name, Some(&req.new_name));
        Ok(())
    }

    pub(crate) async fn switch_profile(
        &self,
        req: ProfileSelection,
        guard: ControlGuard,
    ) -> Result<u64, EngineError> {
        let mut ctl = self.inner.control.lock().await;
        let cat = self.catalog()?;
        if cat.current(&ctl) == req.name {
            return Ok(self.generation());
        }
        let path = cat.existing(&req.name)?;
        let text = fs::read_to_string(&path)?;
        let file = self.profile_file(&text).await?;
        arrived(&file)?;
        let current = self.inner.snapshot.load_full();
        guard.check_config(&current.config, &file.config)?;
        let selection = Some(Selection {
            name: req.name.clone(),
            epoch: Some(current.generation.next().ok_or(EngineError::Exhausted)?.0),
            capture: None,
        });
        let proposal = Proposal {
            config: file.config.clone(),
            layers: Layers {
                file,
                path: Some(path),
                selection,
                overlays: vec![],
                next_id: ctl.layers.next_id,
            },
            removed: ctl.layers.overlays.iter().map(|o| o.wire.clone()).collect(),
            added: None,
            invalidated: vec![],
            write: None,
            renames: Default::default(),
            takeover: None,
        };
        let generation = self
            .inner
            .commit(
                &mut ctl,
                proposal,
                self.inner.env.options.config_dir.clone(),
                None,
                crate::apply::Actor {
                    name: req.actor,
                    account: req.account,
                },
                HistorySource::ProfileSwitch,
            )
            .await?;
        self.current_changed(&req.name);
        Ok(generation)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PROFILE: &str = r#"{
  // imported
  "nodes": [{ "type": "direct", "name": "direct" }],
  "final": "direct"
}
"#;

    #[test]
    fn a_renamed_profile_is_as_old_as_it_was_where_files_cannot_be_linked() {
        let dir = tempfile::tempdir().unwrap();
        let (old, new) = (dir.path().join("old.jsonc"), dir.path().join("new.jsonc"));
        fs::write(&old, PROFILE).unwrap();
        let at = UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
        let file = fs::File::options().write(true).open(&old).unwrap();
        file.set_modified(at).unwrap();
        copied(&old, &new).unwrap();
        assert_eq!(fs::read_to_string(&new).unwrap(), PROFILE);
        assert_eq!(fs::metadata(&new).unwrap().modified().unwrap(), at);
    }

    #[test]
    fn created_offline_profile_is_started_next() {
        let dir = tempfile::tempdir().unwrap();
        let anchor = dir.path().join("config.jsonc");
        fs::write(&anchor, PROFILE).unwrap();
        let registry = crate::Registry::new();
        create_selected_profile(&anchor, "导入", PROFILE, &registry).unwrap();
        let path = selected_config_file(&anchor).unwrap();
        assert_eq!(path.file_name().unwrap(), "导入.jsonc");
        // Kept as written, comments included.
        assert_eq!(fs::read_to_string(&path).unwrap(), PROFILE);
        assert_eq!(profile_names(&anchor).unwrap(), ["默认", "导入"]);
        let Ok(StartupSelection::Saved(saved, _)) = Catalog::new(&anchor).selection() else {
            panic!("saved selection");
        };
        assert!(saved.capture.is_none());

        // A taken name, the default one and an invalid text change nothing.
        assert!(create_selected_profile(&anchor, "导入", PROFILE, &registry).is_err());
        assert!(create_selected_profile(&anchor, "默认", PROFILE, &registry).is_err());
        assert!(create_selected_profile(&anchor, "坏的", "{ \"route\": 1 }", &registry).is_err());
        assert_eq!(profile_names(&anchor).unwrap(), ["默认", "导入"]);
        assert_eq!(selected_config_file(&anchor).unwrap(), path);

        // Back to the first one, and to one that is not there.
        select_profile(&anchor, DEFAULT).unwrap();
        assert_eq!(selected_config_file(&anchor).unwrap(), anchor);
        assert!(select_profile(&anchor, "没有").is_err());
        assert_eq!(selected_config_file(&anchor).unwrap(), anchor);
        select_profile(&anchor, "导入").unwrap();
        let chosen = fs::read(Catalog::new(&anchor).marker()).unwrap();
        // The one chosen already keeps its temporary modifications.
        select_profile(&anchor, "导入").unwrap();
        assert_eq!(fs::read(Catalog::new(&anchor).marker()).unwrap(), chosen);
    }

    /// A startup file that only holds the place is not one to choose from,
    /// whichever version put it there; it is one when it is in use, or was
    /// given a name or anything to do.
    #[test]
    fn the_first_profile_is_the_only_one_listed() {
        let dir = tempfile::tempdir().unwrap();
        let anchor = dir.path().join("config.jsonc");
        add_offline(&anchor, "机场", PROFILE, false).unwrap();
        assert!(anchor.exists());
        assert_eq!(profile_names(&anchor).unwrap(), ["机场"]);
        add_offline(&anchor, "公司", PROFILE, false).unwrap();
        assert_eq!(selected(&anchor).unwrap(), "机场");
        assert_eq!(profile_names(&anchor).unwrap(), ["公司", "机场"]);
        // The first one can go like any other.
        select_profile(&anchor, "公司").unwrap();
        delete_offline(&anchor, "机场").unwrap();
        assert_eq!(profile_names(&anchor).unwrap(), ["公司"]);

        fs::write(&anchor, PROFILE).unwrap();
        assert_eq!(profile_names(&anchor).unwrap(), [DEFAULT, "公司"]);
        // So can the startup file, named or not, once another is in use.
        let rename = |name: &str, new_name: &str| {
            let request = RenameProfile {
                name: name.into(),
                new_name: new_name.into(),
            };
            rename_offline(&anchor, &request).unwrap();
        };
        rename(DEFAULT, "旧的");
        delete_offline(&anchor, "旧的").unwrap();
        assert_eq!(profile_names(&anchor).unwrap(), ["公司"]);
        assert_eq!(fs::read_to_string(&anchor).unwrap(), BLANK);
        rename(DEFAULT, "在用");
        select_profile(&anchor, "在用").unwrap();
        assert!(delete_offline(&anchor, "在用").is_err());
        rename("在用", DEFAULT);
        fs::remove_file(Catalog::new(&anchor).path("公司")).unwrap();
        assert_eq!(profile_names(&anchor).unwrap(), [DEFAULT]);
        rename(DEFAULT, "直连");
        add_offline(&anchor, "机场", PROFILE, true).unwrap();
        assert_eq!(profile_names(&anchor).unwrap(), ["直连", "机场"]);
    }

    #[test]
    fn selections_without_a_version_are_read_and_newer_ones_are_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let anchor = dir.path().join("config.jsonc");
        let catalog = Catalog::new(&anchor);
        fs::create_dir(&catalog.dir).unwrap();
        fs::write(catalog.path("work"), "{}").unwrap();
        fs::write(catalog.marker(), br#"{"name":"work","epoch":4}"#).unwrap();
        assert_eq!(selected_config_file(&anchor).unwrap(), catalog.path("work"));
        let future = br#"{"version":2,"name":{"profile":"work"}}"#;
        fs::write(catalog.marker(), future).unwrap();
        assert_eq!(selected_config_file(&anchor).unwrap(), anchor);
        assert!(matches!(
            load_selection(Some(&anchor)).unwrap(),
            StartupSelection::Fallback(_)
        ));
        assert!(!catalog.marker().exists());
        let saved = fs::read_dir(&catalog.dir)
            .unwrap()
            .flatten()
            .find(|e| e.file_name().to_string_lossy().contains(".unreadable-"))
            .unwrap();
        assert_eq!(fs::read(saved.path()).unwrap(), future);
    }

    #[test]
    fn preflight_uses_the_anchor_and_leaves_the_invalid_selection_for_startup() {
        let dir = tempfile::tempdir().unwrap();
        let anchor = dir.path().join("config.jsonc");
        let catalog = Catalog::new(&anchor);
        fs::create_dir(&catalog.dir).unwrap();
        let saved = Selection {
            name: "work".into(),
            epoch: Some(1),
            capture: None,
        };
        for marker in [b"{broken".to_vec(), serde_json::to_vec(&saved).unwrap()] {
            fs::write(catalog.marker(), &marker).unwrap();
            assert_eq!(selected_config_file(&anchor).unwrap(), anchor);
            assert_eq!(fs::read(catalog.marker()).unwrap(), marker);
        }
    }
}
