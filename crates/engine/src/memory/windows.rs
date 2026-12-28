//! Windows: pages and the private working set.
pub(super) use rivulet_windows::system::{map_pages as map, page_size, resident_bytes as resident};

/// From this many bytes on [`LargeAllocator`](super::LargeAllocator) maps pages.
pub const LARGE: usize = 64 << 10;

/// # Safety
/// `ptr` must be the start of a whole mapping, not used afterwards.
pub(super) unsafe fn unmap(ptr: *mut u8, _size: usize) {
    // SAFETY: the caller's guarantee.
    unsafe { rivulet_windows::system::unmap_pages(ptr) };
}

/// # Safety
/// None needed: there is no advice to give.
pub(super) unsafe fn advise_zeroed(_: *mut u8, _: usize) {}

/// Only glibc has `malloc_trim`.
pub(crate) fn release_free_memory() {}

/// Only Apple's allocator has zones to relieve.
pub(crate) fn relieve_allocator() -> usize {
    0
}
