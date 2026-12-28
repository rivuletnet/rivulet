//! Files that must survive a power cut, and files nobody else may read.
use std::{
    fs::{self, File},
    io,
    path::Path,
};

/// Makes what was created, renamed or removed in the directory `dir`
/// durable. NTFS journals that itself, and opens no directory for it.
pub fn sync_dir(dir: &Path) -> io::Result<()> {
    if cfg!(windows) {
        return Ok(());
    }
    File::open(dir)?.sync_all()
}

/// Creates or empties a file only its owner may open. On Windows the access
/// list of its directory says who may.
pub fn create_private(path: &Path) -> io::Result<File> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let file = options.open(path)?;
    // One an earlier run left keeps the mode it had.
    #[cfg(unix)]
    file.set_permissions(std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
    Ok(file)
}

/// Creates `dir`, and its parents, and closes it to everyone but its owner,
/// also one that exists. On Windows the access list of a directory above says
/// who may open it.
pub fn private_dir(dir: &Path) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // A file system without modes, as on some phones, has none to set.
        if fs::metadata(dir)?.permissions().mode() & 0o077 != 0 {
            let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
        }
    }
    Ok(())
}

/// Move one unreadable file aside before recovering with defaults. Keep only
/// the two newest copies of this particular file, never a similarly named
/// document. Callers must not write the original path if this fails.
pub fn quarantine(path: &Path, cause: impl std::fmt::Display) -> io::Result<String> {
    use std::time::{SystemTime, UNIX_EPOCH};
    let move_file = || -> io::Result<std::path::PathBuf> {
        let dir = path
            .parent()
            .ok_or_else(|| io::Error::other("missing directory"))?;
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| io::Error::other("missing file name"))?;
        if !fs::symlink_metadata(path)?.is_file() {
            return Err(io::Error::other("not a regular file"));
        }
        let prefix = format!("{name}.unreadable-");
        let mut time = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_micros();
        let mut copies = Vec::new();
        for entry in fs::read_dir(dir)?.flatten() {
            if let Some(stamp) = entry
                .file_name()
                .to_str()
                .and_then(|n| n.strip_prefix(&prefix))
                .filter(|s| s.bytes().all(|b| b.is_ascii_digit()))
                .and_then(|s| s.parse::<u128>().ok())
                && entry.file_type().is_ok_and(|t| t.is_file())
            {
                copies.push((stamp, entry.path()));
            }
        }
        // Reserve the name so neither a clock collision nor a symlink can
        // cause an earlier copy to be replaced.
        let target = loop {
            let target = dir.join(format!("{prefix}{time}"));
            match File::create_new(&target) {
                Ok(_) => break target,
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => time += 1,
                Err(e) => return Err(e),
            }
        };
        if let Err(e) = fs::rename(path, &target) {
            let _ = fs::remove_file(&target);
            return Err(e);
        }
        copies.sort_unstable();
        for (_, old) in copies.into_iter().rev().skip(1) {
            let _ = fs::remove_file(old);
        }
        sync_dir(dir)?;
        Ok(target)
    };
    match move_file() {
        Ok(target) => Ok(format!(
            "{cause}; moved {} to {}",
            path.display(),
            target.display()
        )),
        Err(e) => Err(io::Error::new(
            e.kind(),
            format!(
                "{cause}; cannot move {} aside: {e}; writes to this file disabled",
                path.display()
            ),
        )),
    }
}
