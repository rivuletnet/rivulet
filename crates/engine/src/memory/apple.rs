//! macOS and iOS: the zones of the system allocator, and the physical
//! footprint, which each says in its own way.
#[cfg_attr(target_os = "macos", path = "apple/macos.rs")]
#[cfg_attr(target_os = "ios", path = "apple/ios.rs")]
mod footprint;

pub(super) use super::mmap::{map, page_size, unmap};
pub(super) use footprint::resident;

/// From this many bytes on [`LargeAllocator`](super::LargeAllocator) maps pages.
pub const LARGE: usize = 64 << 10;

/// Only glibc has `malloc_trim`. The macOS CLI maps large blocks individually.
pub(crate) fn release_free_memory() {}

/// # Safety
/// None needed: there is no advice to give.
pub(super) unsafe fn advise_zeroed(_: *mut u8, _: usize) {}

unsafe extern "C" {
    fn malloc_zone_pressure_relief(zone: *mut libc::malloc_zone_t, goal: usize) -> usize;
}

/// The system allocator is asked to give back the free pages it holds, in
/// every zone (Apple platforms: `malloc_zone_pressure_relief`, which
/// returns whole free pages of the small block regions; the 16 to 64 KiB
/// regions it keeps anyway, see [`LargeAllocator`](super::LargeAllocator)). Called when the
/// system reports memory pressure and, near a hard memory limit, at every
/// traffic sample. Returns the bytes given back.
pub(crate) fn relieve_allocator() -> usize {
    // SAFETY: a null zone stands for every zone; a goal of 0 asks for as
    // much as possible. The call has no other preconditions.
    unsafe { malloc_zone_pressure_relief(std::ptr::null_mut(), 0) }
}
