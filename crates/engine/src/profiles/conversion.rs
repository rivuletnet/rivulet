//! Recoverable startup conversion. The journal is durable before the first
//! replacement. Restart replays the exact same bytes and generation numbers.
use super::Catalog;
use crate::{
    EngineError, Registry,
    apply::initial_plan,
    device, layers,
    state::{self, Document, Retained, Revision},
};
use rivulet_config::{
    parse_config_with_device,
    structure::{Conversion, convert, document, legacy, prerelease},
};
use rivulet_control::{ConfigProblem, types::HistorySource};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{fs, io, path::Path};

const JOURNAL: &str = "config-conversion.pending";

#[derive(Serialize, Deserialize)]
struct Replacement {
    profile: String,
    before: String,
    after: String,
}

#[derive(Serialize, Deserialize)]
struct Transaction {
    anchor: std::path::PathBuf,
    files: Vec<Replacement>,
    device: Value,
    #[serde(default)]
    keep_device: bool,
    #[serde(default)]
    portable_only: bool,
    history: Vec<Retained>,
    #[serde(default, deserialize_with = "problems")]
    warnings: Vec<ConfigProblem>,
}

/// Problems a journal recorded; a journal of an older build recorded
/// sentences, which are dropped.
fn problems<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<ConfigProblem>, D::Error> {
    Ok(Vec::<Value>::deserialize(d)?
        .into_iter()
        .filter_map(|v| serde_json::from_value(v).ok())
        .collect())
}

fn remove_if_present(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

impl Transaction {
    fn apply(
        self,
        cat: &Catalog<'_>,
        state: &Path,
        recovery: &mut crate::format::Recovery,
    ) -> Result<Vec<ConfigProblem>, EngineError> {
        if self.anchor != fs::canonicalize(cat.anchor)? {
            return Err(
                io::Error::other("conversion journal belongs to a different startup file").into(),
            );
        }
        for file in &self.files {
            let path = cat.existing(&file.profile)?;
            let current = fs::read_to_string(&path)?;
            if current != file.before && current != file.after {
                return Err(EngineError::FileChanged(format!(
                    "{} changed during conversion",
                    path.display()
                )));
            }
        }
        for file in self.files {
            let path = cat.existing(&file.profile)?;
            if fs::read_to_string(&path)? != file.after {
                layers::replace_config_file(&path, &file.after, Some(&file.before))?;
            }
        }
        let generation = self.history.last().map_or(0, |h| h.snapshot.generation);
        if !self.keep_device {
            device::save(state, generation, &self.device)?;
        }
        if !recovery
            .read_only
            .contains(&state.join(state::HISTORY_FILE))
        {
            state::store_history(state, &self.history)?;
        }
        if !self.portable_only {
            let mut loaded = layers::load(state, None);
            if let Some(problem) = loaded.warnings.iter_mut().find(|p| p.entry.is_none()) {
                recovery.problem(state, layers::OVERLAYS_FILE, Some(problem))?;
                recovery
                    .warnings
                    .push((rivulet_control::types::LogLevel::Warn, problem.to_string()));
            } else {
                remove_if_present(&state.join(layers::OVERLAYS_FILE))?;
            }
            remove_if_present(&state.join("capture.json"))?;
        }
        fs::remove_file(state.join(JOURNAL))?;
        rivulet_core::fs::sync_dir(state)?;
        Ok(self.warnings)
    }
}

/// Convert every legacy file before the running engine observes any of them.
pub(crate) fn migrate(
    anchor: &Path,
    selected: Option<&str>,
    state: &Path,
    registry: &Registry,
    limit: usize,
    recovery: &mut crate::format::Recovery,
) -> Result<Vec<ConfigProblem>, EngineError> {
    migrate_profiles(anchor, selected, state, registry, limit, false, recovery)
}

/// Finish legacy profile conversion during service installation, retaining the
/// device file chosen by the installer even if the active profile is legacy.
pub fn convert_service_profiles(
    anchor: &Path,
    state: &Path,
    registry: &Registry,
) -> Result<Vec<ConfigProblem>, EngineError> {
    crate::prepare_state_dir(state)?;
    device::migrate(state)?;
    let selection = super::load_selection(Some(anchor))?;
    let selected = match &selection {
        super::StartupSelection::Saved(marker, _) => Some(marker.name.as_str()),
        _ => None,
    };
    let mut recovery = crate::format::Recovery::default();
    let result = migrate_profiles(
        anchor,
        selected,
        state,
        registry,
        crate::engine::DEFAULT_HISTORY_LIMIT,
        true,
        &mut recovery,
    );
    for (_, warning) in recovery.warnings {
        eprintln!("{warning}");
    }
    result
}

fn migrate_profiles(
    anchor: &Path,
    selected: Option<&str>,
    state: &Path,
    registry: &Registry,
    limit: usize,
    keep_device: bool,
    recovery: &mut crate::format::Recovery,
) -> Result<Vec<ConfigProblem>, EngineError> {
    let cat = Catalog::new(anchor);
    let journal = state.join(JOURNAL);
    match fs::read(&journal) {
        Ok(bytes) => {
            let mut pending: Transaction =
                serde_json::from_slice(&bytes).map_err(io::Error::other)?;
            if keep_device && !pending.keep_device {
                pending.keep_device = true;
                device::write_private(
                    &journal,
                    &serde_json::to_vec(&pending).map_err(io::Error::other)?,
                )?;
            }
            return pending.apply(&cat, state, recovery);
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    let selected = selected.unwrap_or(&cat.startup);
    let mut files = Vec::new();
    let mut warnings = Vec::new();
    let current_device = device::read(state)?;
    let mut device = document(&current_device).map_err(|e| EngineError::Invalid(vec![e]))?;
    // Reading a native startup file alone does not require write access to its
    // directory. Apply the ownership checks before enumerating or replacing files.
    let names = match fs::symlink_metadata(&cat.dir) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => vec![cat.startup.clone()],
        _ => cat.names()?,
    };
    let mut portable_only = true;
    for profile in names {
        let path = cat.path(&profile);
        let text = fs::read_to_string(&path).map_err(|e| {
            io::Error::new(e.kind(), format!("cannot read {}: {e}", path.display()))
        })?;
        let raw = match document(&text) {
            Ok(raw) => raw,
            Err(_) if profile != selected => {
                warnings.push(ConfigProblem::ConversionSkipped {
                    profile: profile.clone(),
                });
                continue;
            }
            Err(e) => return Err(EngineError::Invalid(vec![e])),
        };
        let split = legacy(&raw);
        let converted = if split {
            portable_only = false;
            let converted = convert(&text, registry).map_err(EngineError::Invalid)?;
            if profile == selected && !keep_device {
                device = converted.device.clone();
            }
            converted
        } else if let Some(config_text) =
            prerelease::upgrade(&text, prerelease::profile).map_err(EngineError::Invalid)?
        {
            Conversion {
                config: document(&config_text).map_err(|e| EngineError::Invalid(vec![e]))?,
                config_text,
                device: Value::Null,
                report: Default::default(),
            }
        } else {
            continue;
        };
        files.push((profile, text, converted));
    }
    if files.is_empty() {
        return Ok(warnings);
    }
    cat.check_dir()?;
    let (mut history, error) = state::load_history(state, registry);
    if let Some(mut error) = error {
        recovery.problem(state, state::HISTORY_FILE, Some(&mut error))?;
        recovery
            .warnings
            .push((rivulet_control::types::LogLevel::Warn, error.to_string()));
    }
    let mut generation = device::generation(&current_device)
        .max(history.last().map_or(0, |h| h.snapshot.generation));
    let old_capture = match fs::read(state.join("capture.json")) {
        Ok(bytes) => {
            Some(serde_json::from_slice::<serde_json::Value>(&bytes).map_err(io::Error::other)?)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => match cat.selection()? {
            super::StartupSelection::Saved(marker, _) => marker.capture,
            _ => None,
        },
        Err(e) => return Err(e.into()),
    };
    let mut replacements = vec![];
    files.sort_by_key(|(name, ..)| name == selected);
    for (profile, before, mut split) in files {
        if split.device.is_null() {
            split.device = device.clone();
        }
        if (profile != selected || keep_device) && split.device != device {
            let (reason, problem) = if keep_device {
                (
                    format!(
                        "service device settings take precedence over device settings in profile '{profile}'"
                    ),
                    ConfigProblem::ServiceDeviceKept {
                        profile: profile.clone(),
                    },
                )
            } else {
                (
                    format!(
                        "device settings in profile '{profile}' differ from selected profile '{selected}'"
                    ),
                    ConfigProblem::DeviceDiffers {
                        profile: profile.clone(),
                        selected: selected.to_owned(),
                    },
                )
            };
            split.report.items.push(rivulet_config::import::Item {
                kind: "device".into(),
                location: String::new(),
                name: None,
                status: rivulet_config::import::Status::Skipped,
                reason,
                details: None,
            });
            warnings.push(problem);
        }
        let after = split.config_text;
        let active_device = if keep_device && profile == selected {
            &device
        } else {
            &split.device
        };
        let validated = parse_config_with_device(&after, &active_device.to_string(), registry)
            .map_err(EngineError::Invalid)?;
        generation = generation.checked_add(1).ok_or(EngineError::Exhausted)?;
        history.push(Retained {
            version: None,
            folded: Vec::new(),
            original: Some(before.clone()),
            entry: Revision {
                profile: Some(profile.clone()),
                conversion_report: Some(split.report),
                rule_notes: Vec::new(),
                snapshot: Document {
                    generation,
                    config: split.config.into(),
                },
                diff: initial_plan(&validated),
                applied_at_ms: layers::now_ms(),
                actor: None,
                account: None,
                from_device: None,
                base_dir: anchor.parent().map(|p| p.to_string_lossy().into_owned()),
                file_config: None,
                managed: None,
                overlays: vec![],
                brought: Default::default(),
                source: Some(HistorySource::Conversion),
                invalidated: vec![],
                changed: vec![],
            },
            device: None,
        });
        replacements.push(Replacement {
            profile,
            before,
            after,
        });
    }
    if let Some(capture) = old_capture {
        device["capture"] = json!(capture);
    }
    history.drain(..history.len().saturating_sub(limit.max(1)));
    let tx = Transaction {
        anchor: fs::canonicalize(anchor)?,
        files: replacements,
        device,
        keep_device: keep_device || portable_only,
        portable_only,
        history,
        warnings,
    };
    device::write_private(
        &journal,
        &serde_json::to_vec(&tx).map_err(io::Error::other)?,
    )?;
    tx.apply(&cat, state, recovery)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profiles::DEFAULT;

    fn old(user: &str, target: &str) -> String {
        format!(
            "// local owner: {user}\n{{\"control\":{{\"unix_users\":[\"{user}\"]}},\"route\":{{\"final\":\"{target}\"}}}}"
        )
    }

    #[test]
    fn mixed_members_migrate_once_in_active_inactive_and_following_profiles() {
        let root = tempfile::tempdir().unwrap();
        let anchor = root.path().join("config.jsonc");
        let profiles = root.path().join("profiles");
        let state = root.path().join("state");
        fs::create_dir(&profiles).unwrap();
        fs::create_dir(&state).unwrap();
        let device = "// do not rewrite\n{}";
        fs::write(state.join(device::FILE), device).unwrap();
        fs::write(state.join(layers::OVERLAYS_FILE), "{}").unwrap();
        let text = r#"{
            // original order
            "groups":[{"name":"g","members":[{"subscription":"a","include":"JP","sort":"name"},"direct"],
            "subscriptions":[/* second source */"b"], "include":"HK", "exclude":"slow" // filter
            }],
            "subscriptions":[{"name":"a","type":"local","path":"a"},{"name":"b","type":"local","path":"b"}],
            "final":"g"
        }"#;
        let follow = text
            .replace(
                r#""final":"g""#,
                r#""follow":{"device":"x","profile":"work"}"#,
            )
            .replace(r#","direct""#, "");
        let work = profiles.join("work.jsonc");
        let other = profiles.join("follow.jsonc");
        fs::write(&anchor, text).unwrap();
        fs::write(&work, text).unwrap();
        fs::write(&other, follow).unwrap();
        let registry = Registry::new();
        let run = || {
            migrate(
                &anchor,
                None,
                &state,
                &registry,
                10,
                &mut Default::default(),
            )
            .unwrap()
        };
        assert!(parse_config_with_device(text, "{}", &registry).is_err());
        assert!(run().is_empty());
        for file in [&anchor, &work, &other] {
            let after = fs::read_to_string(file).unwrap();
            for note in ["// original order", "/* second source */", "// filter"] {
                assert_eq!(after.matches(note).count(), 1);
            }
            let config = parse_config_with_device(&after, "{}", &registry).unwrap();
            let members = config.value()["groups"][0]["members"].as_array().unwrap();
            assert_eq!(
                members[0],
                json!({"subscription":"a","include":"JP","sort":"name"})
            );
            assert_eq!(
                members.last().unwrap(),
                &json!({"subscription":"b","include":"HK","exclude":"slow"})
            );
            if file != &other {
                assert_eq!(members[1], "direct");
            }
        }
        assert!(run().is_empty());
        let (history, warning) = state::load_history(&state, &registry);
        assert!(warning.is_none());
        assert_eq!(history.len(), 3);
        assert_eq!(history.last().unwrap().original.as_deref(), Some(text));
        assert_eq!(device::read(&state).unwrap(), device);
        assert!(state.join(layers::OVERLAYS_FILE).exists());
        assert!(
            parse_config_with_device("{}", r#"{"capture":{"mode":"tunn"}}"#, &registry).is_err()
        );
    }

    #[test]
    fn an_unreadable_document_in_an_inactive_profile_does_not_block_startup() {
        let root = tempfile::tempdir().unwrap();
        let anchor = root.path().join("config.jsonc");
        let profiles = root.path().join("profiles");
        let state = root.path().join("state");
        fs::create_dir(&profiles).unwrap();
        fs::create_dir(&state).unwrap();
        fs::write(&anchor, old("local", "direct")).unwrap();
        let broken = profiles.join("broken.jsonc");
        fs::write(&broken, "{").unwrap();
        let warnings = migrate(
            &anchor,
            None,
            &state,
            &Registry::new(),
            2,
            &mut Default::default(),
        )
        .unwrap();
        assert_eq!(warnings.len(), 1);
        assert!(
            matches!(&warnings[0], ConfigProblem::ConversionSkipped { profile } if profile == "broken"),
            "{warnings:?}"
        );
        assert_eq!(fs::read_to_string(broken).unwrap(), "{");
        assert_eq!(
            document(&fs::read_to_string(anchor).unwrap()).unwrap(),
            json!({"final":"direct"})
        );
    }

    #[test]
    fn service_conversion_retains_the_installed_device_and_records_the_legacy_profile() {
        let root = tempfile::tempdir().unwrap();
        let anchor = root.path().join("config.jsonc");
        let state_dir = root.path().join("state");
        fs::create_dir(&state_dir).unwrap();
        let source = old("legacy-user", "direct");
        fs::write(&anchor, &source).unwrap();
        let installed =
            "// Rivulet device generation 8\n{\"control\":{\"unix_users\":[\"service-user\"]}}";
        fs::write(state_dir.join(device::FILE), installed).unwrap();
        let registry = Registry::new();
        let warnings = convert_service_profiles(&anchor, &state_dir, &registry).unwrap();
        assert_eq!(warnings.len(), 1);
        assert_eq!(device::read(&state_dir).unwrap(), installed);
        let (history, error) = state::load_history(&state_dir, &registry);
        assert!(error.is_none());
        assert_eq!(history[0].original.as_deref(), Some(source.as_str()));
        assert_eq!(history[0].snapshot.generation, 9);
        assert!(
            convert_service_profiles(&anchor, &state_dir, &registry)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn converted_profiles_have_private_sources_and_separate_public_generations() {
        let root = tempfile::tempdir().unwrap();
        let anchor = root.path().join("config.jsonc");
        let profiles = root.path().join("profiles");
        let state_dir = root.path().join("state");
        fs::create_dir(&profiles).unwrap();
        fs::create_dir(&state_dir).unwrap();
        let first = old("private-first", "direct");
        let second = old("private-second", "block");
        fs::write(&anchor, &first).unwrap();
        fs::write(profiles.join("work.jsonc"), &second).unwrap();
        fs::write(state_dir.join(layers::OVERLAYS_FILE), "legacy").unwrap();
        let registry = Registry::new();
        let run = || {
            migrate(
                &anchor,
                Some("work"),
                &state_dir,
                &registry,
                2,
                &mut Default::default(),
            )
            .unwrap()
        };
        assert_eq!(run().len(), 1);
        let (entries, warning) = state::load_history(&state_dir, &registry);
        assert!(warning.is_none());
        assert_eq!(entries.len(), 2);
        for (i, (name, source, target)) in [(DEFAULT, &first, "direct"), ("work", &second, "block")]
            .into_iter()
            .enumerate()
        {
            let entry = &entries[i];
            assert_eq!(entry.snapshot.generation, i as u64 + 1);
            assert_eq!(entry.profile.as_deref(), Some(name));
            assert_eq!(entry.source, Some(HistorySource::Conversion));
            assert_eq!(entry.original.as_ref(), Some(source));
            assert_eq!(*entry.snapshot.config, json!({"final":target}));
            let wire = serde_json::to_value(&entry.entry).unwrap();
            assert!(wire.get("original").is_none());
            assert!(!wire.to_string().contains("private-"));
            assert_eq!(wire["profile"], name);
            assert_eq!(wire["source"], "conversion");
        }
        assert!(
            entries[0]
                .conversion_report
                .as_ref()
                .unwrap()
                .items
                .iter()
                .any(|i| i.kind == "device")
        );
        let settings = document(&device::read(&state_dir).unwrap()).unwrap();
        assert_eq!(settings["control"]["unix_users"], json!(["private-second"]));
        assert!(!state_dir.join(layers::OVERLAYS_FILE).exists());
        assert!(run().is_empty());
        fs::write(profiles.join("third.jsonc"), old("private-third", "direct")).unwrap();
        run();
        let history = fs::read_to_string(state_dir.join(state::HISTORY_FILE)).unwrap();
        assert!(!history.contains("private-first"));
        let (retained, warning) = state::load_history(&state_dir, &registry);
        assert!(warning.is_none());
        assert_eq!(
            retained
                .iter()
                .map(|h| h.snapshot.generation)
                .collect::<Vec<_>>(),
            [2, 3]
        );
    }
    #[tokio::test]
    async fn rollback_to_a_portable_conversion_keeps_source_comments() {
        use crate::{Engine, EngineOptions};
        let dir = tempfile::tempdir().unwrap();
        let anchor = dir.path().join("config.jsonc");
        fs::write(
            &anchor,
            r#"// owner note
        {"groups":[{"type":"urltest","name":"g","members":["block"],"tolerance":25}],"final":"g"}"#,
        )
        .unwrap();
        let mut options = EngineOptions::new(dir.path().join("state"), dir.path().join("cache"));
        options.config_file = Some(anchor.clone());
        options.config_dir = Some(dir.path().to_owned());
        let engine = Engine::start_from_file(Registry::new(), options)
            .await
            .unwrap();
        let generation = engine
            .history()
            .await
            .into_iter()
            .find(|entry| entry.source == Some(HistorySource::Conversion))
            .unwrap()
            .generation;
        engine.rollback(generation, None, None).await.unwrap();
        let text = fs::read_to_string(&anchor).unwrap();
        assert!(text.contains("// owner note"));
        assert_eq!(document(&text).unwrap()["groups"][0]["tolerance"], "25ms");
        engine.shutdown();
    }

    #[tokio::test]
    async fn rollback_of_a_converted_generation_preserves_the_active_device() {
        use crate::{Engine, EngineOptions};
        use rivulet_control::types::DeviceUpdate;
        let dir = tempfile::tempdir().unwrap();
        let anchor = dir.path().join("config.jsonc");
        let state = dir.path().join("state");
        fs::create_dir(dir.path().join("profiles")).unwrap();
        fs::write(&anchor, old("original", "direct")).unwrap();
        fs::write(
            dir.path().join("profiles/work.jsonc"),
            old("other", "block"),
        )
        .unwrap();
        let options = || {
            let mut options = EngineOptions::new(&state, dir.path().join("cache"));
            options.config_file = Some(anchor.clone());
            options.config_dir = Some(dir.path().to_owned());
            options
        };
        let engine = Engine::start_from_file(Registry::new(), options())
            .await
            .unwrap();
        let history = engine.history().await;
        let work = history
            .iter()
            .find(|entry| entry.profile.as_deref() == Some("work"))
            .unwrap();
        let before = engine.device_settings();
        let update = DeviceUpdate {
            base_generation: before.generation,
            changes: json!({"control":{"unix_users":["present"]}})
                .as_object()
                .unwrap()
                .clone(),
        };
        let generation = engine.set_device(update.clone()).await.unwrap();
        assert!(generation > before.generation);
        assert!(matches!(
            engine.set_device(update).await,
            Err(EngineError::Conflict { .. })
        ));
        let recorded = engine.history().await;
        // Going back leaves these alone, so there is no version to go back to.
        assert_eq!(recorded.len(), history.len());
        assert_eq!(recorded.last().unwrap().generation, generation);
        engine.shutdown();
        let engine = Engine::start_from_file(Registry::new(), options())
            .await
            .unwrap();
        assert_eq!(engine.device_settings().generation, generation);
        engine.rollback(work.generation, None, None).await.unwrap();
        assert_eq!(
            engine.snapshot().config().value(),
            &json!({"final":"block"})
        );
        assert_eq!(
            engine.device_settings().settings["control"]["unix_users"],
            json!(["present"])
        );
        let converted = engine.revision_view(work.generation).await.unwrap();
        assert!(converted.conversion_report.is_some());
        let public = json!([engine.history().await, converted]).to_string();
        assert!(!public.contains("unix_users"));
        assert!(!public.contains("// local owner"));
        engine.shutdown();
    }
}
