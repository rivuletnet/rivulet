//! Whole pages from `mmap`, on every Unix.

pub fn page_size() -> usize {
    // SAFETY: `sysconf` reads a configuration value and has no
    // preconditions.
    usize::try_from(unsafe { libc::sysconf(libc::_SC_PAGESIZE) }).unwrap_or(super::PAGE_ALIGN)
}
/// Null when there is no memory.
pub fn map(size: usize) -> *mut u8 {
    // SAFETY: an anonymous private mapping at an address of the kernel's
    // choosing touches no existing memory.
    let ptr = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            size,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_ANON | libc::MAP_PRIVATE,
            -1,
            0,
        )
    };
    if ptr == libc::MAP_FAILED {
        std::ptr::null_mut()
    } else {
        ptr.cast()
    }
}
/// # Safety
/// `ptr` and `size` must be one whole mapping, not used afterwards.
pub unsafe fn unmap(ptr: *mut u8, size: usize) {
    // SAFETY: the caller's guarantee.
    unsafe { libc::munmap(ptr.cast(), size) };
}
