//! C libraries other than glibc: Android's and musl.

/// From this many bytes on [`LargeAllocator`](crate::LargeAllocator) maps
/// pages.
pub const LARGE: usize = 64 << 10;

/// Only glibc has `malloc_trim`.
pub(crate) fn release_free_memory() {}

/// # Safety
/// None needed: there is no advice to give.
pub(crate) unsafe fn advise_zeroed(_: *mut u8, _: usize) {}
