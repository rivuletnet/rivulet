//! What to go back to when the kernel ends before a change another device
//! made is confirmed: written before the change is made, gone once it is
//! confirmed or taken back. A kernel that finds one as it starts puts the
//! files back before it reads them, whatever ended the one before it, also
//! the change itself.
use super::store::Store;
use crate::{layers, profiles, profiles::StartupSelection, state};
use rivulet_control::types::{AgentChange, Overlay};
use rivulet_core::tag::Tag;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
};

const VERSION: u32 = 1;

/// What a change by another device can change, as the files have it.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Files {
    /// The configuration in use; none where there are no others. Not where its
    /// file is: an update of an app on a phone moves that.
    pub selection: Option<profiles::Selection>,
    pub text: Option<String>,
    pub overlays: Vec<Overlay>,
    pub selections: BTreeMap<Tag, Tag>,
}

/// A change that is not confirmed.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Journal {
    version: u32,
    /// Its identifier, as the device that made it chose it.
    pub change: String,
    /// The device.
    pub device: String,
    pub before: Files,
    /// Absent while it is being made.
    pub after: Option<Files>,
    /// What it did, for whoever sits here.
    pub view: Option<AgentChange>,
}

pub(crate) fn path(state_dir: &Path) -> PathBuf {
    Store::new(state_dir).dir().join("unconfirmed.json")
}

impl Journal {
    pub fn new(change: String, device: String, before: Files) -> Self {
        Self {
            version: VERSION,
            change,
            device,
            before,
            after: None,
            view: None,
        }
    }

    pub fn write(&self, state_dir: &Path) -> io::Result<()> {
        crate::device::write_private(&path(state_dir), &serde_json::to_vec(self)?)
    }
}

/// The change is confirmed or taken back.
pub(crate) fn clear(state_dir: &Path) -> io::Result<()> {
    match fs::remove_file(path(state_dir)) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// A change that was not confirmed when the kernel ended.
pub(crate) struct Interrupted {
    pub journal: Journal,
    /// Whether it was taken back: not when somebody changed the same since.
    /// The next kernel tries again what failed.
    pub taken_back: io::Result<bool>,
}

/// Takes back what an earlier kernel left unconfirmed.
pub(crate) fn recover(state_dir: &Path, anchor: Option<&Path>) -> io::Result<Option<Interrupted>> {
    let bytes = match fs::read(path(state_dir)) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let journal: Journal = serde_json::from_slice(&bytes)?;
    if journal.version != VERSION {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!(
                "cannot replay link/unconfirmed.json version {}; upgrade Rivulet or restore a matching backup",
                journal.version
            ),
        ));
    }
    let taken_back = put_back(state_dir, anchor, &journal);
    // Last: a kernel that ends before starts over.
    if taken_back.is_ok() {
        clear(state_dir)?;
    }
    Ok(Some(Interrupted {
        journal,
        taken_back,
    }))
}

/// Puts back what is still as the change left it; whether that is all of it.
fn put_back(state_dir: &Path, anchor: Option<&Path>, journal: &Journal) -> io::Result<bool> {
    let Journal { before, after, .. } = journal;
    let mut whole = true;
    // While a change is made nobody else changes anything: without what it
    // led to, whatever differs from before is of the change.
    let epoch = |files: &Files| files.selection.as_ref().and_then(|s| s.epoch);
    let mut in_use = epoch(before);
    if let Some(anchor) = anchor {
        let now = match profiles::load_selection(Some(anchor)).map_err(io::Error::other)? {
            StartupSelection::Saved(selection, _) => selection.epoch,
            StartupSelection::Anchor | StartupSelection::Fallback(_) => None,
        };
        if now != epoch(before) {
            if after.as_ref().is_none_or(|after| epoch(after) == now) {
                profiles::restore_selection(anchor, before.selection.as_ref())?;
            } else {
                in_use = now;
            }
        }
    }
    if in_use != epoch(before) {
        // Another configuration was chosen since.
        return Ok(false);
    }
    // Whether it is still the one in use after the change.
    let switched = after
        .as_ref()
        .is_some_and(|after| epoch(after) != epoch(before));
    let path = anchor.map(|anchor| profiles::file_of(anchor, before.selection.as_ref()));
    if let (Some(path), Some(text)) = (path, before.text.as_ref().filter(|_| !switched)) {
        let now = match fs::read_to_string(&path) {
            Ok(now) => now,
            // Called something else since.
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(e),
        };
        let left = after.as_ref().map(|after| after.text.as_deref());
        if left.is_none_or(|left| left == Some(now.as_str())) {
            layers::replace_config_file(&path, text, Some(&now))?;
        } else {
            whole = now == *text;
        }
    }
    let overlays = |now: Vec<Overlay>| {
        let Some(after) = after else {
            return before.overlays.clone();
        };
        let has = |list: &[Overlay], id: u64| list.iter().any(|overlay| overlay.id == id);
        // Those chosen for another configuration went with it.
        let mut now = if switched { Vec::new() } else { now };
        now.retain(|overlay| {
            has(&before.overlays, overlay.id) || !has(&after.overlays, overlay.id)
        });
        let gone = before.overlays.iter();
        now.extend(gone.filter(|o| !has(&after.overlays, o.id)).cloned());
        now.sort_by_key(|overlay| overlay.id);
        now
    };
    layers::restore_overlays(state_dir, epoch(before), overlays)?;
    state::restore_selections(
        state_dir,
        &before.selections,
        after.as_ref().map(|a| &a.selections),
    )?;
    Ok(whole)
}
