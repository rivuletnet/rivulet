//! glibc keeps freed blocks for reuse.

/// From this many bytes on [`LargeAllocator`](crate::LargeAllocator) maps
/// pages. This keeps multi-MiB zeroed allocations (notably Quinn's receive
/// batches with UDP GRO) out of reusable arenas. Once glibc raises its
/// mmap threshold, clearing those batches can fault in every page even
/// for a tiny exchange. Leave ordinary relay buffers on the system heap.
pub const LARGE: usize = 1 << 20;

/// Asks the allocator to return freed memory it still holds to the system.
/// glibc keeps freed blocks below its mmap threshold (64 KiB reads are)
/// in its arenas; `malloc_trim` gives back every whole free page.
pub(crate) fn release_free_memory() {
    // SAFETY: `malloc_trim` only rearranges the allocator's own free
    // lists and has no preconditions.
    unsafe { libc::malloc_trim(0) };
}

/// QUIC often touches only the first packet of a multi-MiB batch.
/// Transparent huge pages can turn that into a 2 MiB fault.
///
/// # Safety
/// `ptr` and `size` must be one whole anonymous mapping.
pub(crate) unsafe fn advise_zeroed(ptr: *mut u8, size: usize) {
    // SAFETY: the caller's guarantee. The advice changes no contents.
    // Unsupported kernels can ignore it.
    unsafe { libc::madvise(ptr.cast(), size, libc::MADV_NOHUGEPAGE) };
}
