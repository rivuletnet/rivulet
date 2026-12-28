//! Descriptors inherited across `exec` from this process's previous
//! executable: a supervisor replaced by a new build keeps reading its
//! kernels' standard error (`rivulet supervise --adopt-kernel`).
#![allow(unsafe_code)]
use std::os::fd::{FromRawFd, OwnedFd};

/// Takes ownership of descriptor `raw`, named on the command line by the
/// previous executable, if it is open. Each number must be taken once.
pub(crate) fn take(raw: i32) -> Option<OwnedFd> {
    if raw < 3 {
        return None;
    }
    // SAFETY: F_GETFD only reads the descriptor's flags; an invalid number
    // fails with EBADF.
    if unsafe { libc::fcntl(raw, libc::F_GETFD) } < 0 {
        return None;
    }
    // SAFETY: the descriptor is open (checked above), was left open across
    // `exec` by the previous executable for this process to read, and is
    // taken once, at startup, before anything else could own the number.
    Some(unsafe { OwnedFd::from_raw_fd(raw) })
}
