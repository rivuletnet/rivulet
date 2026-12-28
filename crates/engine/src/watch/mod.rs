//! Waiting for the system instead of waking up to look: changes to local
//! files (kqueue on Apple systems, inotify on Linux and Android) and the
//! wall clock being set (a `notify(3)` key on Apple systems, a timer file
//! descriptor that the kernel cancels on Linux and Android). Windows has change
//! notifications for the files and nothing for the clock.
//!
//! Both may report more than happened: the callers then look for
//! themselves (file fingerprints, the schedule against the wall clock).
//! Where neither works, callers fall back to looking periodically.
use std::{
    collections::BTreeSet,
    io,
    path::{Path, PathBuf},
};

#[cfg(any(target_os = "macos", target_os = "ios"))]
#[allow(unsafe_code)]
mod apple;
#[cfg(any(target_os = "linux", target_os = "android"))]
mod linux;
#[cfg(windows)]
mod windows;

#[cfg(any(target_os = "macos", target_os = "ios"))]
use apple as sys;
#[cfg(any(target_os = "linux", target_os = "android"))]
use linux as sys;
#[cfg(windows)]
use windows as sys;

/// Registers `fd` with the runtime for reading.
#[cfg(unix)]
#[allow(unsafe_code)]
fn readable(
    fd: std::os::fd::OwnedFd,
) -> io::Result<tokio::io::unix::AsyncFd<std::os::fd::OwnedFd>> {
    // SAFETY: an `OwnedFd` stays open, and the same descriptor, until the
    // `AsyncFd` drops it.
    Ok(unsafe {
        tokio::io::unix::AsyncFd::register_with_interest(fd, tokio::io::Interest::READABLE)
    }?)
}

/// Follows a set of files: each file, the directory it is in, and the same
/// for where a symbolic link leads, so a file written in place, replaced
/// by a rename or swapped through a link all count.
pub struct FileWatch {
    sys: sys::Files,
}
impl std::fmt::Debug for FileWatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FileWatch").finish_non_exhaustive()
    }
}

impl FileWatch {
    /// Starts following nothing; fails where the system cannot report
    /// file changes (too many watches, for example).
    pub fn new() -> io::Result<Self> {
        Ok(Self {
            sys: sys::Files::new()?,
        })
    }

    /// Follows `files` from now on instead of what it followed before.
    /// Files that do not exist are followed through their directory.
    pub fn watch(&mut self, files: &[PathBuf]) -> io::Result<()> {
        let (files, dirs) = targets(files);
        self.sys.watch(&files, &dirs)
    }

    /// Resolves at the next change to what is followed (or something near
    /// it, such as another file in the same directory).
    pub async fn changed(&mut self) -> io::Result<()> {
        self.sys.changed().await
    }
}

/// The files to follow and the directories they are in, links resolved
/// in addition to the paths as given.
fn targets(files: &[PathBuf]) -> (BTreeSet<PathBuf>, BTreeSet<PathBuf>) {
    let mut out = BTreeSet::new();
    let mut dirs = BTreeSet::new();
    let mut add = |path: &Path| {
        out.insert(path.to_path_buf());
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            dirs.insert(dir.to_path_buf());
        }
    };
    for file in files {
        let file = std::path::absolute(file).unwrap_or_else(|_| file.clone());
        add(&file);
        if let Ok(real) = std::fs::canonicalize(&file)
            && real != file
        {
            add(&real);
        }
    }
    (out, dirs)
}

/// Notices the wall clock being set: by hand, or a large correction by
/// the time service.
pub(crate) struct ClockSet {
    sys: sys::Clock,
}

impl ClockSet {
    pub fn new() -> io::Result<Self> {
        Ok(Self {
            sys: sys::Clock::new()?,
        })
    }

    /// Resolves the next time the wall clock is set.
    pub async fn changed(&mut self) -> io::Result<()> {
        self.sys.changed().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[cfg(unix)]
    #[test]
    fn links_are_followed_to_where_they_lead() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real");
        std::fs::create_dir(&real).unwrap();
        std::fs::write(real.join("set.json"), "{}").unwrap();
        let link = dir.path().join("set.json");
        std::os::unix::fs::symlink(real.join("set.json"), &link).unwrap();
        let (files, dirs) = targets(std::slice::from_ref(&link));
        let real = std::fs::canonicalize(&real).unwrap();
        assert!(files.contains(&link) && files.contains(&real.join("set.json")));
        assert!(dirs.contains(dir.path()) && dirs.contains(&real));
    }

    async fn sees(watch: &mut FileWatch, what: &str) {
        tokio::time::timeout(Duration::from_secs(5), watch.changed())
            .await
            .unwrap_or_else(|_| panic!("{what} not seen"))
            .unwrap();
    }
    async fn quiet(watch: &mut FileWatch) -> bool {
        tokio::time::timeout(Duration::from_millis(200), watch.changed())
            .await
            .is_err()
    }

    #[tokio::test]
    async fn writes_replacements_and_new_files_are_seen() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("set.json");
        std::fs::write(&file, "a").unwrap();
        let mut watch = FileWatch::new().unwrap();
        watch.watch(std::slice::from_ref(&file)).unwrap();
        assert!(quiet(&mut watch).await, "nothing happened yet");
        // Reading it is not a change.
        let _ = std::fs::read(&file).unwrap();
        assert!(quiet(&mut watch).await, "a read woke it");
        // Written in place.
        std::fs::write(&file, "bb").unwrap();
        sees(&mut watch, "a write").await;
        watch.watch(std::slice::from_ref(&file)).unwrap();
        // Replaced by a rename, as editors save.
        let tmp = dir.path().join("set.json.tmp");
        std::fs::write(&tmp, "ccc").unwrap();
        std::fs::rename(&tmp, &file).unwrap();
        sees(&mut watch, "a replacement").await;
        watch.watch(std::slice::from_ref(&file)).unwrap();
        // Removed, then created again.
        std::fs::remove_file(&file).unwrap();
        sees(&mut watch, "a removal").await;
        watch.watch(std::slice::from_ref(&file)).unwrap();
        std::fs::write(&file, "d").unwrap();
        sees(&mut watch, "a new file").await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_clock_watch_starts_and_stays_quiet() {
        let mut clock = ClockSet::new().unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(200), clock.changed())
                .await
                .is_err()
        );
    }
}
