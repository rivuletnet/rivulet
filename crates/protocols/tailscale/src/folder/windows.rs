use super::Entry;
use crate::taildrop::Place;
use rivulet_windows::fs::{create_private_dir, free_space, links, rename_new};
use std::{
    fs::{File, OpenOptions},
    io,
    os::windows::fs::{FileTypeExt, MetadataExt, OpenOptionsExt},
    path::PathBuf,
    time::UNIX_EPOCH,
};

const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
const FILE_SHARE_READ: u32 = 1;
const FILE_SHARE_WRITE: u32 = 2;

/// The opened directory. It is opened without sharing deletion, so nobody
/// can put another one in its place meanwhile and the path stays its name.
pub(crate) struct Folder {
    /// In the form that takes names as they are (`\\?\`), reserved ones and
    /// those ending in a dot too.
    path: PathBuf,
    _open: File,
}

fn regular(meta: &std::fs::Metadata) -> bool {
    meta.is_file()
        && !meta.file_type().is_symlink_file()
        && meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0
}

impl Folder {
    /// Opens the directory of `place`, creating it when missing: the inbox
    /// private to this process and administrators, `taildrop_directory` with
    /// the access list it takes over from its parent.
    pub fn open(place: &Place) -> io::Result<Self> {
        let path = match place {
            Place::Inbox(path) => {
                create_private_dir(path)?;
                path
            }
            Place::Directory(path) => {
                std::fs::create_dir_all(path)?;
                path
            }
        };
        let path = std::fs::canonicalize(path)?;
        let open = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(&path)?;
        let meta = open.metadata()?;
        if !meta.is_dir() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(io::ErrorKind::NotADirectory.into());
        }
        Ok(Self { path, _open: open })
    }

    /// The regular files in it.
    pub fn entries(&self) -> io::Result<Vec<Entry>> {
        let mut out = Vec::new();
        for entry in std::fs::read_dir(&self.path)? {
            let entry = entry?;
            // Of the entry itself, not of what a link leads to.
            let (Ok(name), Ok(meta)) = (entry.file_name().into_string(), entry.metadata()) else {
                continue;
            };
            if regular(&meta) {
                out.push(Entry {
                    name,
                    size: meta.len(),
                    modified_ms: meta
                        .modified()?
                        .duration_since(UNIX_EPOCH)
                        .map_or(0, |d| d.as_millis() as u64),
                });
            }
        }
        Ok(out)
    }

    /// Bytes that can still be written.
    pub fn free(&self) -> Option<u64> {
        free_space(&self.path).ok()
    }

    /// Opens (creating it if needed) a partial file for writing. One that
    /// exists must be a regular file with a single link: anything else
    /// someone else put there.
    pub fn write(&self, name: &str, _: &Place) -> io::Result<File> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(self.path.join(name))?;
        if !regular(&file.metadata()?) || links(&file)? != 1 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "a partial file of that name exists and is not this daemon's",
            ));
        }
        Ok(file)
    }

    /// Opens a regular file; anything else is not found.
    pub fn read(&self, name: &str) -> io::Result<File> {
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(self.path.join(name))?;
        if !regular(&file.metadata()?) {
            return Err(io::ErrorKind::NotFound.into());
        }
        Ok(file)
    }

    pub fn remove(&self, name: &str) -> io::Result<()> {
        std::fs::remove_file(self.path.join(name))
    }

    /// Renames `from` to `to` unless `to` exists.
    pub fn rename_new(&self, from: &str, to: &str) -> io::Result<()> {
        rename_new(&self.path.join(from), &self.path.join(to))
    }

    /// Files take over the directory's access list.
    pub fn give(&self, _: &File) {}
}

/// Clients pass no files on Windows; what cannot be read fails when it is.
pub(crate) fn readable(_: &File) -> io::Result<bool> {
    Ok(true)
}

/// As [`readable`].
pub(crate) fn writable(_: &File) -> io::Result<bool> {
    Ok(true)
}
