//! The service's log file (`rivulet supervise --log-file`): the
//! supervisor's standard error, with its own messages and the kernel's,
//! rotated by size. launchd has no rotation of its own; under systemd the
//! journal keeps the log instead.
//!
//! The file is put on standard error (descriptor 2), so whatever writes
//! there, a panic message included, lands in it. Writes through [`Writer`]
//! are counted; once the file reaches its limit it is renamed to `.1`
//! (older copies move up, the oldest dropped) and a new file
//! takes its place on standard error. A supervisor that replaced itself
//! with a new executable (an upgrade) opens the same file again and goes
//! on counting from its size.
#[cfg(windows)]
use rivulet_windows::fs::OpenOptionsExt;
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
};

struct Log {
    path: PathBuf,
    limit: u64,
    keep: u32,
    size: AtomicU64,
    /// Held while rotating.
    rotating: Mutex<()>,
}

static LOG: OnceLock<Log> = OnceLock::new();

/// Opens `path` for appending (its directory made when missing) and puts it on standard error; rotates it at
/// `limit` bytes, keeping `keep` old copies.
pub(crate) fn open(path: &Path, limit: u64, keep: u32) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let size = install(path)?;
    let log = Log {
        path: path.to_owned(),
        limit,
        keep,
        size: AtomicU64::new(size),
        rotating: Mutex::new(()),
    };
    if LOG.set(log).is_err() {
        return Err(io::Error::other("the log file is open already"));
    }
    Ok(())
}

/// Opens `path` and puts it on standard error; returns its size.
fn install(path: &Path) -> io::Result<u64> {
    let file = fs::OpenOptions::new()
        .append(true)
        .create(true)
        .mode(0o600)
        .open(path)?;
    // launchd made it before, for everyone to read.
    #[cfg(unix)]
    restrict(&file)?;
    let size = file.metadata()?.len();
    #[cfg(unix)]
    rustix::stdio::dup2_stderr(&file)?;
    #[cfg(windows)]
    rivulet_windows::console::replace_stderr(file)?;
    Ok(size)
}

/// Lets nobody else read `file`; on a Mac the administrators may read root's.
#[cfg(unix)]
fn restrict(file: &fs::File) -> io::Result<()> {
    use std::os::unix::fs::{PermissionsExt, fchown};
    /// The group `admin`.
    const ADMIN: u32 = 80;
    let shared = cfg!(target_os = "macos") && crate::paths::is_root();
    if shared {
        fchown(file, None, Some(ADMIN))?;
    }
    let mode = if shared { 0o640 } else { 0o600 };
    file.set_permissions(fs::Permissions::from_mode(mode))
}

/// Counts `n` bytes written to standard error and rotates when the file is
/// full.
fn wrote(n: usize) {
    let Some(log) = LOG.get() else {
        return;
    };
    let size = log.size.fetch_add(n as u64, Ordering::Relaxed) + n as u64;
    if size < log.limit {
        return;
    }
    let Ok(_guard) = log.rotating.try_lock() else {
        return;
    };
    // Another writer may have rotated meanwhile.
    if log.size.load(Ordering::Relaxed) < log.limit {
        return;
    }
    match rotate(&log.path, log.keep) {
        Ok(size) => log.size.store(size, Ordering::Relaxed),
        // Keep writing to the full file rather than lose lines; try again
        // after the next limit's worth.
        Err(e) => {
            log.size.store(0, Ordering::Relaxed);
            let _ = writeln!(
                io::stderr(),
                "supervisor: cannot rotate the log {}: {e}",
                log.path.display()
            );
        }
    }
}

fn numbered(path: &Path, n: u32) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(format!(".{n}"));
    PathBuf::from(name)
}

/// Moves `path` to `path.1` (and each older copy one up, dropping the
/// oldest), then puts a new file on standard error.
fn rotate(path: &Path, keep: u32) -> io::Result<u64> {
    shift(path, keep)?;
    install(path)
}

/// Moves `path` to `path.1` and each older copy one up, dropping the
/// oldest, so at most `keep` copies remain beside it.
fn shift(path: &Path, keep: u32) -> io::Result<()> {
    if keep == 0 {
        return fs::remove_file(path);
    }
    let _ = fs::remove_file(numbered(path, keep));
    for n in (1..keep).rev() {
        match fs::rename(numbered(path, n), numbered(path, n + 1)) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
    }
    fs::rename(path, numbered(path, 1))
}

/// Standard error, counted against the log file's limit when there is
/// one: for the supervisor's own messages and the kernel's lines.
pub(crate) struct Writer;

impl Write for Writer {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = io::stderr().write(buf)?;
        wrote(n);
        Ok(n)
    }
    fn write_all(&mut self, buf: &[u8]) -> io::Result<()> {
        io::stderr().write_all(buf)?;
        wrote(buf.len());
        Ok(())
    }
    fn flush(&mut self) -> io::Result<()> {
        io::stderr().flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotation_keeps_a_bounded_number_of_copies() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rivulet.log");
        for text in ["a", "b", "c", "d"] {
            fs::write(&path, text).unwrap();
            shift(&path, 3).unwrap();
        }
        fs::write(&path, "e").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "e");
        assert_eq!(fs::read_to_string(numbered(&path, 1)).unwrap(), "d");
        assert_eq!(fs::read_to_string(numbered(&path, 2)).unwrap(), "c");
        assert_eq!(fs::read_to_string(numbered(&path, 3)).unwrap(), "b");
        assert!(!numbered(&path, 4).exists());
        shift(&path, 0).unwrap();
        assert!(!path.exists());
    }
}
