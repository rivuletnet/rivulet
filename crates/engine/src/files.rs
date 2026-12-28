//! Files that components read when they are built, as their factories report
//! them ([`SettingsFactory::files`]): checking that they can be read, and
//! deciding which components a changed file or base directory rebuilds.
//!
//! [`SettingsFactory::files`]: rivulet_core::component::SettingsFactory::files
use crate::{
    registry::Registry,
    rulesets::{Fingerprint, resolve},
};
use rivulet_config::{ComponentId, ComponentSettings, Config, Diagnostic, FactoryLookup};
use rivulet_core::component::FileRef;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

/// One file a component reads, as configured and as last read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FilePrint {
    /// The path as configured; relative paths resolve against the base
    /// directory, giving [`Fingerprint::path`].
    pub configured: PathBuf,
    pub print: Fingerprint,
}

/// The files of every component that reports any, in report order.
pub(crate) type ComponentFiles = BTreeMap<ComponentId, Vec<FilePrint>>;

/// Reads every file the components of `config` report, relative paths from
/// `base` (the process working directory when `None`), and has each
/// component's factory check the content
/// ([`SettingsFactory::check_file`](rivulet_core::component::SettingsFactory::check_file)).
/// A file that cannot be read or fails the check gives a diagnostic at the
/// field that names it; every such file is reported.
pub(crate) async fn read(
    config: &Config,
    registry: &Registry,
    base: Option<&Path>,
) -> Result<ComponentFiles, Vec<Diagnostic>> {
    let mut files = ComponentFiles::new();
    let mut errors = Vec::new();
    for (id, comp) in config.components() {
        let ComponentSettings::Protocol(settings) = &comp.settings else {
            continue;
        };
        let factory = registry.lookup(id.kind, &comp.protocol);
        for used in &comp.files {
            let path = resolve(base, &used.file);
            let (print, content) = match Fingerprint::read(path.clone()).await {
                Ok(read) => read,
                Err(e) => {
                    errors.push(used.diagnostic(format!("cannot read {}: {e}", path.display())));
                    continue;
                }
            };
            let file = FileRef {
                file: used.file.clone(),
                path: used.field.clone(),
            };
            if let Some(Err(e)) = factory.map(|f| f.check_file(settings, &file, &content)) {
                errors.push(used.diagnostic(format!("{}: {e}", path.display())));
                continue;
            }
            files.entry(id.clone()).or_default().push(FilePrint {
                configured: used.file.clone(),
                print,
            });
        }
    }
    if errors.is_empty() {
        Ok(files)
    } else {
        Err(errors)
    }
}

/// Components of `new` whose files differ from what `known` recorded for the
/// same component, with why: `base directory changed` when a relative path
/// now resolves elsewhere, or `file '<path>' changed` when the content
/// differs. Files `known` has no record of for the component (it is new, or
/// its configuration changed) are left to the configuration diff.
pub(crate) fn changes(new: &ComponentFiles, known: &ComponentFiles) -> Vec<(ComponentId, String)> {
    let mut changed = Vec::new();
    for (id, prints) in new {
        let Some(old) = known.get(id) else { continue };
        let reason = prints.iter().find_map(|now| {
            let before = old.iter().find(|o| o.configured == now.configured)?;
            if before.print.path != now.print.path {
                Some("base directory changed".to_owned())
            } else if before.print.content != now.print.content {
                Some(format!("file '{}' changed", now.configured.display()))
            } else {
                None
            }
        });
        if let Some(reason) = reason {
            changed.push((id.clone(), reason));
        }
    }
    changed
}

/// Renders diagnostics for a warning or a policy error.
pub(crate) fn describe(errors: &[Diagnostic]) -> String {
    errors
        .iter()
        .map(|d| format!("{}: {}", d.path, d.message))
        .collect::<Vec<_>>()
        .join("; ")
}
