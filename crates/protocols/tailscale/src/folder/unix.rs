use super::Entry;
use crate::taildrop::Place;
use rustix::{
    fs::{AtFlags, FileType, Mode, OFlags, RenameFlags, Stat},
    io::Errno,
};
use std::{
    fs::File,
    io,
    os::{
        fd::{AsFd, OwnedFd},
        unix::fs::DirBuilderExt,
    },
    path::Path,
};

/// The opened directory.
pub(crate) struct Folder(OwnedFd);

fn regular(stat: &Stat) -> bool {
    FileType::from_raw_mode(stat.st_mode) == FileType::RegularFile
}

fn mtime_ms(stat: &Stat) -> u64 {
    let secs = u64::try_from(stat.st_mtime).unwrap_or(0);
    // Signed on some platforms, unsigned on others.
    let nanos = u64::try_from(i128::from(stat.st_mtime_nsec)).unwrap_or(0);
    secs.saturating_mul(1000).saturating_add(nanos / 1_000_000)
}

/// Hands `fd` to the owner of `like` when this process runs as root.
fn give(fd: &impl AsFd, like: &Stat) {
    if rustix::process::geteuid().is_root() && like.st_uid != 0 {
        let _ = rustix::fs::fchown(
            fd,
            Some(rustix::fs::Uid::from_raw(like.st_uid)),
            Some(rustix::fs::Gid::from_raw(like.st_gid)),
        );
    }
}

impl Folder {
    /// Opens the directory of `place`, creating it when missing: the inbox
    /// private to this process, `taildrop_directory` like its parent's owner.
    pub fn open(place: &Place) -> io::Result<Self> {
        let (path, mode) = match place {
            Place::Inbox(path) => (path, 0o700),
            Place::Directory(path) => (path, 0o755),
        };
        let open = |path: &Path| {
            rustix::fs::open(
                path,
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
                Mode::empty(),
            )
        };
        match open(path) {
            Ok(fd) => return Ok(Self(fd)),
            Err(Errno::NOENT) => {}
            Err(e) => return Err(e.into()),
        }
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(mode)
            .create(path)?;
        let fd = open(path)?;
        if let Place::Directory(path) = place
            && let Some(parent) = path.parent()
            && let Ok(owner) = rustix::fs::stat(parent)
        {
            give(&fd, &owner);
        }
        Ok(Self(fd))
    }

    /// The regular files in it.
    pub fn entries(&self) -> io::Result<Vec<Entry>> {
        let mut out = Vec::new();
        for entry in rustix::fs::Dir::read_from(&self.0)? {
            let entry = entry?;
            let Ok(name) = entry.file_name().to_str() else {
                continue;
            };
            if let Ok(stat) = rustix::fs::statat(&self.0, name, AtFlags::SYMLINK_NOFOLLOW)
                && regular(&stat)
            {
                out.push(Entry {
                    name: name.to_owned(),
                    size: u64::try_from(stat.st_size).unwrap_or(0),
                    modified_ms: mtime_ms(&stat),
                });
            }
        }
        Ok(out)
    }

    /// Bytes that can still be written.
    pub fn free(&self) -> Option<u64> {
        let stat = rustix::fs::fstatvfs(&self.0).ok()?;
        Some(stat.f_bavail.saturating_mul(stat.f_frsize))
    }

    /// Opens (creating it if needed) a partial file for writing. One that
    /// exists must be a regular file with a single link owned by this
    /// process: anything else someone else put there.
    pub fn write(&self, name: &str, place: &Place) -> io::Result<File> {
        let mode = match place {
            Place::Inbox(_) => 0o600,
            Place::Directory(_) => 0o644,
        };
        let fd = rustix::fs::openat(
            &self.0,
            name,
            OFlags::RDWR | OFlags::CREATE | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::from_raw_mode(mode),
        )?;
        let stat = rustix::fs::fstat(&fd)?;
        if !regular(&stat)
            || stat.st_nlink != 1
            || stat.st_uid != rustix::process::geteuid().as_raw()
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "a partial file of that name exists and is not this daemon's",
            ));
        }
        Ok(File::from(fd))
    }

    /// Opens a regular file; anything else is not found.
    pub fn read(&self, name: &str) -> io::Result<File> {
        let fd = match rustix::fs::openat(
            &self.0,
            name,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        ) {
            Err(Errno::LOOP) => return Err(io::ErrorKind::NotFound.into()),
            opened => opened?,
        };
        if !regular(&rustix::fs::fstat(&fd)?) {
            return Err(io::ErrorKind::NotFound.into());
        }
        Ok(File::from(fd))
    }

    pub fn remove(&self, name: &str) -> io::Result<()> {
        Ok(rustix::fs::unlinkat(&self.0, name, AtFlags::empty())?)
    }

    /// Renames `from` to `to` unless `to` exists.
    pub fn rename_new(&self, from: &str, to: &str) -> io::Result<()> {
        let dir = &self.0;
        match rustix::fs::renameat_with(dir, from, dir, to, RenameFlags::NOREPLACE) {
            Ok(()) => Ok(()),
            // File systems without the flag: a hard link fails the same way.
            Err(Errno::INVAL) | Err(Errno::NOSYS) | Err(Errno::NOTSUP) => {
                rustix::fs::linkat(dir, from, dir, to, AtFlags::empty())?;
                rustix::fs::unlinkat(dir, from, AtFlags::empty())?;
                Ok(())
            }
            Err(e) => Err(e.into()),
        }
    }

    /// Hands a file to the directory's owner when this process runs as root.
    pub fn give(&self, file: &File) {
        if let Ok(owner) = rustix::fs::fstat(&self.0) {
            give(file, &owner);
        }
    }
}

/// Whether a file a client passed is open for reading.
pub(crate) fn readable(file: &File) -> io::Result<bool> {
    Ok(rustix::fs::fcntl_getfl(file)? & OFlags::RWMODE != OFlags::WRONLY)
}

/// Whether a file a client passed is open for writing.
pub(crate) fn writable(file: &File) -> io::Result<bool> {
    Ok(rustix::fs::fcntl_getfl(file)? & OFlags::RWMODE != OFlags::RDONLY)
}
