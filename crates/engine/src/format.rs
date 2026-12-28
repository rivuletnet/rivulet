//! One downgrade barrier for all persistent data, including device identity,
//! pairing permissions and configuration history. Bump before writing anything
//! an older reader could misinterpret or discard, even if it still decodes.
use rivulet_control::{StateProblem, StateProblemKind, types::LogLevel};
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

const MARKER: &str = "state-format";
const CURRENT: u32 = 3;

fn version(dir: &Path) -> io::Result<Option<u32>> {
    let path = dir.join(MARKER);
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound && !path.is_symlink() => return Ok(None),
        Err(e) => return Err(e),
    };
    match text.trim().parse::<u32>() {
        Ok(v @ 1..=CURRENT) => Ok(Some(v)),
        Err(e) if *e.kind() == std::num::IntErrorKind::PosOverflow => Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "state directory uses a newer format; open it with a newer version of Rivulet",
        )),
        Ok(v) if v > CURRENT => Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!(
                "state directory {} uses newer format {v} (supported up to {CURRENT}); open it with a newer version of Rivulet or restore a matching backup in a separate directory",
                dir.display()
            ),
        )),
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("invalid state format in {}", path.display()),
        )),
    }
}

/// Check compatibility before service changes. Unmarked directories are v1.
pub fn check_state_dir(dir: &Path) -> io::Result<()> {
    match version(dir) {
        // Preflight must not consume the warning or change any file.
        Err(e) if e.kind() == io::ErrorKind::InvalidData => Ok(()),
        result => result.map(drop),
    }
}

/// Establish the state format before migration, startup or offline writes.
pub fn prepare_state_dir(dir: &Path) -> io::Result<()> {
    let mut recovery = Recovery::default();
    let result = prepare(dir, &mut recovery);
    for (_, message) in recovery.warnings {
        eprintln!("{message}");
    }
    result
}

pub(crate) fn prepare(dir: &Path, recovery: &mut Recovery) -> io::Result<()> {
    let current = match version(dir) {
        Err(e) if e.kind() == io::ErrorKind::InvalidData => {
            let path = dir.join(MARKER);
            let message = recovery.aside(&path, e)?;
            recovery.warnings.push((LogLevel::Warn, message));
            if recovery.read_only.contains(&path) {
                return Ok(());
            }
            None
        }
        result => result?,
    };
    match current {
        Some(CURRENT) => return Ok(()),
        Some(_) => {
            return crate::device::write_private(
                &dir.join(MARKER),
                format!("{CURRENT}\n").as_bytes(),
            );
        }
        None => {}
    }
    fs::create_dir_all(dir)?;
    let mut staged = tempfile::NamedTempFile::new_in(dir)?;
    writeln!(staged, "{CURRENT}")?;
    staged.as_file().sync_all()?;
    match staged.persist_noclobber(dir.join(MARKER)) {
        Ok(_) => rivulet_core::fs::sync_dir(dir),
        Err(e) if e.error.kind() == io::ErrorKind::AlreadyExists => check_state_dir(dir),
        Err(e) => Err(e.error),
    }
}

/// Startup warnings are collected before the log and event hub exist.
#[derive(Default)]
pub(crate) struct Recovery {
    pub takeover: bool,
    pub warnings: Vec<(LogLevel, String)>,
    pub read_only: Vec<PathBuf>,
}

impl Recovery {
    pub fn aside(&mut self, path: &Path, cause: impl std::fmt::Display) -> io::Result<String> {
        if self.takeover {
            return Err(io::Error::other(format!(
                "cannot take over with unreadable {}: {cause}",
                path.display()
            )));
        }
        Ok(
            rivulet_core::fs::quarantine(path, cause).unwrap_or_else(|e| {
                self.read_only.push(path.to_owned());
                e.to_string()
            }),
        )
    }

    pub fn problem(
        &mut self,
        dir: &Path,
        file: &str,
        problem: Option<&mut StateProblem>,
    ) -> io::Result<()> {
        if let Some(problem) =
            problem.filter(|p| p.problem != StateProblemKind::SaveFailed && p.entry.is_none())
        {
            let cause = problem.error.take().unwrap_or_else(|| {
                format!(
                    "unsupported version {}",
                    problem.version.unwrap_or_default()
                )
            });
            problem.error = Some(self.aside(&dir.join(file), cause)?);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Engine, EngineOptions, Registry};

    #[test]
    fn keeps_only_two_copies_and_never_touches_unrelated_files() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let path = dir.join("runtime-state.json");
        for keep in [
            "runtime-state.json.unreadable-user",
            "other.json.unreadable-1",
        ] {
            fs::write(dir.join(keep), "unrelated").unwrap();
        }
        for contents in ["first", "second", "third"] {
            fs::write(&path, contents).unwrap();
            let message = rivulet_core::fs::quarantine(&path, "invalid").unwrap();
            assert!(message.contains("runtime-state.json.unreadable-"));
        }
        let mut contents: Vec<_> = fs::read_dir(dir)
            .unwrap()
            .flatten()
            .map(|e| fs::read_to_string(e.path()).unwrap())
            .collect();
        contents.sort();
        assert_eq!(contents, ["second", "third", "unrelated", "unrelated"]);
    }

    #[tokio::test]
    async fn a_failed_move_disables_only_the_damaged_file_for_this_run() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let path = dir.join("runtime-state.json");
        // A directory is not a movable state file, even running as root.
        fs::create_dir(&path).unwrap();
        let engine = Engine::start(
            Registry::new(),
            EngineOptions::new(dir, dir),
            r#"{"final":"direct"}"#,
        )
        .await
        .unwrap();
        assert!(
            engine
                .logs(&Default::default())
                .entries
                .iter()
                .any(|entry| entry.message.contains("writes to this file disabled"))
        );
        fs::remove_dir(&path).unwrap();
        engine.set_mode("global").await.unwrap();
        assert_eq!(engine.mode(), "global");
        engine.shutdown();
        assert!(!path.exists());
        assert!(dir.join("config-history.json").exists());
    }

    #[test]
    fn interrupted_changes_are_kept_if_recovery_cannot_read_the_target() {
        for file in ["runtime-state.json", "overlays.json"] {
            let root = tempfile::tempdir().unwrap();
            let dir = root.path();
            let journal = dir.join("link/unconfirmed.json");
            fs::create_dir(dir.join("link")).unwrap();
            let bytes = br#"{"version":1,"change":"sample","device":"sample",
                "before":{"overlays":[],"selections":{}}}"#;
            fs::write(&journal, bytes).unwrap();
            let path = dir.join(file);
            fs::write(&path, r#"{"version":99}"#).unwrap();
            let interrupted = crate::link::journal::recover(dir, None).unwrap().unwrap();
            assert!(interrupted.taken_back.is_err());
            assert_eq!(fs::read(&journal).unwrap(), bytes);
            assert_eq!(fs::read_to_string(path).unwrap(), r#"{"version":99}"#);
        }
    }

    #[tokio::test]
    async fn a_future_unconfirmed_change_is_not_replayed_or_forgotten() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let file = dir.join("config.jsonc");
        let config = r#"{"final":"direct"}"#;
        fs::write(&file, config).unwrap();
        let journal = dir.join("link/unconfirmed.json");
        fs::create_dir(dir.join("link")).unwrap();
        let bytes = serde_json::to_vec(&serde_json::json!({
            "version":99,"change":"sample","device":"sample",
            "before":{"text":"{}","overlays":[],"selections":{}}
        }))
        .unwrap();
        fs::write(&journal, &bytes).unwrap();
        let mut options = EngineOptions::new(dir, dir);
        options.config_file = Some(file.clone());
        let engine = Engine::start_from_file(Registry::new(), options)
            .await
            .unwrap();
        engine.shutdown();
        assert_eq!(fs::read_to_string(file).unwrap(), config);
        assert!(!journal.exists());
        let saved = fs::read_dir(dir.join("link"))
            .unwrap()
            .flatten()
            .find(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with("unconfirmed.json.unreadable-")
            })
            .unwrap();
        assert_eq!(fs::read(saved.path()).unwrap(), bytes);
    }

    #[tokio::test]
    async fn future_state_stops_before_migration_or_offline_pairing() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let file = dir.join("config.jsonc");
        fs::write(&file, r#"{"outbounds":[]}"#).unwrap();
        prepare_state_dir(dir).unwrap();
        assert_eq!(version(dir).unwrap(), Some(CURRENT));
        for marker in [&(CURRENT + 1).to_string()[..], "4294967296"] {
            fs::write(dir.join(MARKER), marker).unwrap();
            let mut options = EngineOptions::new(dir, dir);
            options.config_file = Some(file.clone());
            let Err(e) = Engine::start_from_file(Registry::new(), options).await else {
                panic!()
            };
            assert!(e.to_string().contains("format"));
            let e = crate::offline_request(
                &file,
                dir,
                dir,
                &Registry::new(),
                "link.status",
                serde_json::json!({}),
            )
            .await
            .unwrap_err();
            assert!(e.message.contains("format"), "{e}");
            assert!(crate::convert_service_profiles(&file, dir, &Registry::new()).is_err());
            assert_eq!(fs::read_to_string(dir.join(MARKER)).unwrap(), marker);
            assert_eq!(fs::read_dir(dir).unwrap().count(), 2);
        }
    }
}
