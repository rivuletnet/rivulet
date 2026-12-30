//! What tells whether a file was written or replaced, without reading it.
use std::{
    fs::File,
    io,
    path::Path,
    time::{Duration, SystemTime},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FileStamp {
    pub len: u64,
    modified: Option<SystemTime>,
    /// The volume and the file on it.
    id: (u64, u64),
    /// When its content or attributes last changed, in the system's units.
    changed: (i64, i64),
}

/// Opens the file a configuration names. Only a regular one: a pipe would
/// hold the reader until somebody writes, and a device may never end.
pub(crate) fn open_named(path: &Path) -> io::Result<File> {
    if !std::fs::metadata(path)?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not a regular file",
        ));
    }
    File::open(path)
}

impl FileStamp {
    /// A rename may update the change time while preserving the file.
    pub fn same_file(&self, other: &Self) -> bool {
        self.id == other.id
    }

    /// Whether a write after `now` is sure to change the stamp. The systems
    /// count the time of a write in ticks of up to 16 ms, so one right after
    /// another can leave the same stamp.
    pub fn settled(&self, now: SystemTime) -> bool {
        const TICK: Duration = Duration::from_millis(30);
        self.modified
            .and_then(|at| now.duration_since(at).ok())
            .is_some_and(|age| age > TICK)
    }

    #[cfg(unix)]
    pub fn of(file: &File) -> io::Result<Self> {
        Ok(Self::from_metadata(&file.metadata()?))
    }
    #[cfg(unix)]
    pub fn at(path: &Path) -> io::Result<Self> {
        Ok(Self::from_metadata(&std::fs::metadata(path)?))
    }
    #[cfg(unix)]
    fn from_metadata(meta: &std::fs::Metadata) -> Self {
        use std::os::unix::fs::MetadataExt;
        Self {
            len: meta.len(),
            modified: meta.modified().ok(),
            id: (meta.dev(), meta.ino()),
            changed: (meta.ctime(), meta.ctime_nsec()),
        }
    }

    #[cfg(windows)]
    pub fn of(file: &File) -> io::Result<Self> {
        let meta = file.metadata()?;
        let id = rivulet_windows::fs::file_id(file)?;
        Ok(Self {
            len: meta.len(),
            modified: meta.modified().ok(),
            id: (id.volume, id.index),
            changed: (rivulet_windows::fs::changed(file)?, 0),
        })
    }
    #[cfg(windows)]
    pub fn at(path: &Path) -> io::Result<Self> {
        Self::of(&File::open(path)?)
    }
}
