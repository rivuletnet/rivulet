//! The directory received files go to, as [`crate::taildrop`] uses it.
//!
//! The daemon may be privileged and the directory writable by others, so
//! everything is relative to the opened directory, links are not followed,
//! and nothing is ever replaced.
#[cfg_attr(unix, path = "folder/unix.rs")]
#[cfg_attr(windows, path = "folder/windows.rs")]
mod imp;

pub(crate) use imp::{Folder, readable, writable};

/// A regular file in the directory.
pub(crate) struct Entry {
    pub name: String,
    pub size: u64,
    pub modified_ms: u64,
}
