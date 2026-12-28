//! Linux and Android: the resident size from `/proc`, and what depends on the
//! C library's allocator.
#[cfg_attr(target_env = "gnu", path = "linux/glibc.rs")]
#[cfg_attr(not(target_env = "gnu"), path = "linux/other.rs")]
mod libc_malloc;

pub(super) use super::mmap::{map, page_size, unmap};
pub use libc_malloc::LARGE;
pub(super) use libc_malloc::advise_zeroed;
pub(crate) use libc_malloc::release_free_memory;

/// Resident pages from `/proc/self/statm` times the page size. Embedded in
/// an Android app this is the whole app's process, interface included.
pub(super) fn resident() -> Option<u64> {
    let statm = std::fs::read_to_string("/proc/self/statm").ok()?;
    let pages: u64 = statm.split_whitespace().nth(1)?.parse().ok()?;
    // SAFETY: `sysconf` only reads a configuration value and has no
    // preconditions; `_SC_PAGESIZE` is a valid name on Linux and Android.
    let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    Some(pages.saturating_mul(u64::try_from(page).ok()?))
}

/// Only Apple's allocator has zones to relieve.
pub(crate) fn relieve_allocator() -> usize {
    0
}
