//! Stage the invoking user's device settings for a macOS system service.
use crate::Failure;
use rivulet_config::structure::document;
use std::{
    fs,
    io::{self, Read, Write},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    process::Command,
};

pub(super) fn file_text(path: &Path) -> io::Result<String> {
    let mut file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("expected a regular settings file"));
    }
    let mut text = String::new();
    file.read_to_string(&mut text)?;
    Ok(text)
}

fn read(path: &Path, optional: bool) -> Result<Option<String>, Failure> {
    match file_text(path) {
        Ok(text) => Ok(Some(text)),
        Err(e) if optional && e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(Failure::new(format!("cannot read {}: {e}", path.display()))),
    }
}

/// A direct root invocation has no originating user. App installations supply
/// the path explicitly because their administrator prompt does not use sudo.
fn sudo_source() -> Result<Option<PathBuf>, Failure> {
    let Some(uid) = std::env::var("SUDO_UID")
        .ok()
        .and_then(|s| s.parse::<u32>().ok())
        .filter(|uid| *uid != 0)
    else {
        return Ok(None);
    };
    let xdg = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute());
    if let Some(base) = xdg {
        return Ok(Some(base.join("rivulet/device.jsonc")));
    }
    let output = Command::new("/usr/bin/sudo")
        .args([
            "-n",
            "-H",
            "-u",
            &format!("#{uid}"),
            "--",
            "/bin/sh",
            "-c",
            "printf '%s' \"$HOME\"",
        ])
        .output()
        .map_err(|e| Failure::new(format!("cannot find the invoking user's home: {e}")))?;
    use std::os::unix::ffi::OsStringExt;
    let home = PathBuf::from(std::ffi::OsString::from_vec(output.stdout));
    if !output.status.success() || !home.is_absolute() {
        return Err(Failure::new(
            "cannot find the invoking user's home; pass --device-settings",
        ));
    }
    Ok(Some(home.join(".local/state/rivulet/device.jsonc")))
}

pub(super) fn source(explicit: Option<&Path>) -> Result<Option<String>, Failure> {
    match explicit {
        Some(path) => read(path, false),
        None => sudo_source()?
            .map(|p| read(&p, true))
            .transpose()
            .map(Option::flatten),
    }
}

pub(super) fn existing(state: &Path) -> Result<Option<String>, Failure> {
    read(&state.join("device.jsonc"), true)
}

/// Never replace existing machine settings. Publishing a fully written private
/// file without clobbering also resolves simultaneous installers atomically.
pub(super) fn install(state: &Path, source: &str) -> Result<&'static str, Failure> {
    let path = state.join("device.jsonc");
    let result = (|| -> io::Result<&'static str> {
        fs::create_dir_all(state)?;
        let mut file = tempfile::NamedTempFile::new_in(state)?;
        file.write_all(source.as_bytes())?;
        file.as_file().sync_all()?;
        match file.persist_noclobber(&path) {
            Ok(_) => {
                fs::File::open(state)?.sync_all()?;
                Ok("copied")
            }
            Err(e) if e.error.kind() == io::ErrorKind::AlreadyExists => {
                let current = file_text(&path)?;
                Ok(
                    if document(&current)
                        .ok()
                        .zip(document(source).ok())
                        .is_some_and(|(a, b)| a == b)
                    {
                        "kept_existing"
                    } else {
                        "kept_existing_different"
                    },
                )
            }
            Err(e) => Err(e.error),
        }
    })();
    result.map_err(|e| Failure::new(format!("cannot install {}: {e}", path.display())))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn new_settings_are_private_and_existing_settings_keep_their_original_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let source = "// device\n{\"proxy\":{\"port\":7890}}";
        assert_eq!(install(dir.path(), source).unwrap(), "copied");
        let path = dir.path().join("device.jsonc");
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            install(dir.path(), "{\"proxy\":{\"port\":7890}}").unwrap(),
            "kept_existing"
        );
        assert_eq!(
            install(dir.path(), "{}").unwrap(),
            "kept_existing_different"
        );
        assert_eq!(fs::read_to_string(path).unwrap(), source);
    }
}
