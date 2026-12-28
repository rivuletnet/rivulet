//! Machine-local settings, separate from portable profiles and their overlays.
use std::{
    fs,
    io::{self, Write},
    path::Path,
};

pub(crate) const FILE: &str = "device.jsonc";

/// Read machine settings from the specified state directory. Missing settings are empty.
pub fn read(dir: &Path) -> io::Result<String> {
    use rivulet_config::structure::prerelease;
    let text = original(dir)?;
    Ok(prerelease::upgrade(&text, prerelease::device)
        .ok()
        .flatten()
        .unwrap_or(text))
}

pub(crate) fn migrate(dir: &Path) -> Result<(), crate::EngineError> {
    use rivulet_config::structure::prerelease;
    let text = original(dir)?;
    if let Some(upgraded) =
        prerelease::upgrade(&text, prerelease::device).map_err(crate::EngineError::Invalid)?
    {
        let backup = dir.join("device.pre-release.jsonc");
        if !backup.try_exists()? {
            write_private(&backup, text.as_bytes())?;
        }
        write_private(&dir.join(FILE), upgraded.as_bytes())?;
    }
    Ok(())
}

fn original(dir: &Path) -> io::Result<String> {
    match fs::read_to_string(dir.join(FILE)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok("{}".into()),
        other => other,
    }
}

// The token and its settings must survive the same atomic rename. The JSONC
// header is storage metadata, outside the document returned by device.get.
const GENERATION_PREFIX: &str = "// Rivulet device generation ";

pub(crate) fn generation(text: &str) -> u64 {
    text.lines()
        .next()
        .and_then(|line| line.strip_prefix(GENERATION_PREFIX))
        .and_then(|value| value.parse().ok())
        .unwrap_or(0)
}

pub(crate) fn save(dir: &Path, generation: u64, settings: &serde_json::Value) -> io::Result<()> {
    let json = serde_json::to_string_pretty(settings)?;
    write_private(
        &dir.join(FILE),
        format!("{GENERATION_PREFIX}{generation}\n{json}\n").as_bytes(),
    )
}

/// Persist sensitive settings and conversion history with owner-only permissions.
pub(crate) fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let directory = path
        .parent()
        .ok_or_else(|| io::Error::other("missing state directory"))?;
    let mut staged = tempfile::NamedTempFile::new_in(directory)?;
    // On Unix the mode of such a file; here it would have the directory's list.
    #[cfg(windows)]
    rivulet_windows::fs::restrict(staged.path())?;
    staged.write_all(bytes)?;
    staged.as_file().sync_all()?;
    staged.persist(path)?;
    rivulet_core::fs::sync_dir(directory)
}

impl crate::Engine {
    /// Current device settings read together with their concurrency token.
    pub fn device_settings(&self) -> rivulet_control::types::DeviceSettings {
        let current = self.snapshot();
        rivulet_control::types::DeviceSettings {
            generation: current.generation().0,
            settings: current.config().device().clone(),
        }
    }

    /// Change local settings through the same atomic preparation used by profile changes.
    pub async fn set_device(
        &self,
        update: rivulet_control::types::DeviceUpdate,
    ) -> Result<u64, crate::EngineError> {
        self.set_device_guarded(update, crate::engine::ControlGuard::Open)
            .await
    }

    pub(crate) async fn set_device_guarded(
        &self,
        update: rivulet_control::types::DeviceUpdate,
        guard: crate::engine::ControlGuard,
    ) -> Result<u64, crate::EngineError> {
        self.set_device_with(update, guard, None).await
    }

    /// Changes device settings; `policy` says what happens to the flows of
    /// the components the change replaces.
    pub(crate) async fn set_device_with(
        &self,
        update: rivulet_control::types::DeviceUpdate,
        guard: crate::engine::ControlGuard,
        policy: Option<crate::FlowPolicy>,
    ) -> Result<u64, crate::EngineError> {
        let mut ctl = self.inner.control.lock().await;
        let current = self.snapshot();
        // What came since is no conflict while the device settings are as they
        // were read: a subscription's first download often comes between a
        // client's reading and writing.
        if !(current.device_since.0..=current.generation.0).contains(&update.base_generation) {
            crate::engine::check_generation(Some(update.base_generation), &current)?;
        }
        let device =
            rivulet_config::structure::update_device(current.config().device(), &update.changes)
                .map_err(|e| crate::EngineError::Invalid(vec![e]))?;
        let proposal = self
            .inner
            .propose(&ctl, &current, crate::layers::Edit::Device(&device))
            .await?;
        guard.check(&current, &proposal)?;
        if &device == current.config().device() {
            return Ok(current.generation().0);
        }
        self.inner
            .commit(
                &mut ctl,
                proposal,
                current.base_dir.clone(),
                policy,
                crate::apply::Actor::requested(),
                rivulet_control::types::HistorySource::Device,
            )
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_preserves_device_original_generation_and_comments() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        let old = r#"// Rivulet device generation 42
        {"capture":{"mode":"tun"},"control":{"http":{"session_ttl_s":7200 /* hours */}},
        "inbounds":[{"type":"mixed","handshake_timeout_ms":1500}],
        "endpoints":{"ts":{"system_interface_mtu":0,"system_interface_name":""}}}"#;
        fs::write(dir.join(FILE), old).unwrap();
        let preview = read(dir).unwrap();
        assert_eq!(original(dir).unwrap(), old);
        migrate(dir).unwrap();
        migrate(dir).unwrap();
        assert_eq!(original(dir).unwrap(), preview);
        assert_eq!(generation(&preview), 42);
        assert_eq!(preview.matches("/* hours */").count(), 1);
        assert_eq!(
            fs::read_to_string(dir.join("device.pre-release.jsonc")).unwrap(),
            old
        );
        assert_eq!(
            rivulet_config::structure::document(&preview).unwrap(),
            serde_json::json!({
                "capture":{"tun":true,"system_proxy":false},"inbounds":[{"type":"mixed","handshake_timeout":"1500ms"}],
                "control":{"http":{"session_ttl":"7200s"}},"endpoints":{"ts":{}}
            })
        );
    }
}
