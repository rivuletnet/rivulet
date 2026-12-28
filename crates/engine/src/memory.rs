//! The daemon's resident memory, for `stats.get`: one system query per
//! platform; and giving the buffer pool's idle memory back to the system
//! after a burst, or at once when the process nears a hard memory limit
//! ([`crate::EngineOptions::memory_limit`], an iOS network extension's).
#![allow(unsafe_code)]
#[cfg(any(target_os = "macos", target_os = "ios"))]
mod apple;
#[cfg(not(any(target_os = "macos", target_os = "ios", windows)))]
mod linux;
/// Pages from the system.
#[cfg(unix)]
mod mmap;
#[cfg(windows)]
mod windows;

#[cfg(any(target_os = "macos", target_os = "ios"))]
use apple as system;
#[cfg(not(any(target_os = "macos", target_os = "ios", windows)))]
use linux as system;
#[cfg(windows)]
use windows as system;

use rivulet_core::buf::BufPool;
use std::{sync::Mutex, time::Duration};
pub use system::LARGE;
pub(crate) use system::{release_free_memory, relieve_allocator};
use tokio::time::Instant;

/// Idle bytes the buffer pool keeps when it gives memory back: one 64 KiB
/// read in each direction for eight busy connections, so ordinary browsing
/// after a pause does not go back to the allocator.
pub(crate) const POOL_FLOOR: usize = 1 << 20;
/// While traffic moves, how often idle blocks that were not needed since
/// the previous time are freed. A block left over from a burst goes after
/// one to two of these.
pub(crate) const TRIM_EVERY: Duration = Duration::from_secs(10);
/// After the traffic sampler rests (nothing moved for a sample), how long
/// until everything idle above [`POOL_FLOOR`] is freed.
pub(crate) const QUIET: Duration = Duration::from_secs(10);
/// The share of [`crate::EngineOptions::memory_limit`], in percent, from
/// which every traffic sample gives all idle pool blocks back.
pub const MEMORY_PRESSURE: u64 = 80;

/// Gives the buffer pool's idle blocks back, at the pace of the traffic
/// sampler: no wakeups of its own while traffic moves, and a single one
/// [`QUIET`] after the sampler rests, only if there is something to give.
#[derive(Clone)]
pub(crate) struct PoolKeeper {
    pool: BufPool,
    last_trim: std::sync::Arc<Mutex<Instant>>,
    /// The memory limit and how to read the footprint it limits.
    limit: Option<(u64, fn() -> u64)>,
}
impl std::fmt::Debug for PoolKeeper {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PoolKeeper")
            .field("limit", &self.limit.map(|(limit, _)| limit))
            .finish_non_exhaustive()
    }
}
impl PoolKeeper {
    /// Must be called within a Tokio runtime, like every other method.
    /// `limit` is the process's hard memory limit, if it has one.
    pub fn new(pool: BufPool, limit: Option<u64>) -> Self {
        Self::with_footprint(
            pool,
            limit.map(|limit| (limit, resident_bytes as fn() -> u64)),
        )
    }
    fn with_footprint(pool: BufPool, limit: Option<(u64, fn() -> u64)>) -> Self {
        Self {
            pool,
            last_trim: std::sync::Arc::new(Mutex::new(Instant::now())),
            limit,
        }
    }
    /// Whether the process is near its memory limit.
    pub fn pressed(&self) -> bool {
        self.limit
            .is_some_and(|(limit, footprint)| footprint() >= limit / 100 * MEMORY_PRESSURE)
    }
    /// Called at every traffic sample: every [`TRIM_EVERY`], frees what
    /// stayed idle since the previous time. Near the memory limit, frees
    /// every idle block at once.
    pub fn tick(&self) {
        if self.pressed() {
            if self.pool.shrink(0) > 0 {
                release_free_memory();
            }
            relieve_allocator();
            return;
        }
        let mut last = self.last_trim.lock().unwrap();
        if last.elapsed() < TRIM_EVERY {
            return;
        }
        *last = Instant::now();
        drop(last);
        if self.pool.trim(POOL_FLOOR) > 0 {
            release_free_memory();
        }
    }
    /// The system is short of memory: every idle block goes back, the
    /// floor included. Returns the bytes freed.
    pub fn relieve(&self) -> usize {
        let freed = self.pool.shrink(0);
        if freed > 0 {
            release_free_memory();
        }
        relieve_allocator();
        freed
    }
    /// The pool's bytes, for `stats.get`.
    pub fn stats(&self) -> rivulet_control::types::BufferPoolStats {
        let stats = self.pool.stats();
        rivulet_control::types::BufferPoolStats {
            used_bytes: stats.used as u64,
            idle_bytes: stats.idle as u64,
        }
    }
    /// Waits while the traffic sampler rests: if idle blocks exceed the
    /// floor, frees them after [`QUIET`]; then never resolves. Nothing
    /// wakes when there is nothing to free.
    pub async fn rest(&self) {
        if self.pool.stats().idle > POOL_FLOOR {
            tokio::time::sleep(QUIET).await;
            *self.last_trim.lock().unwrap() = Instant::now();
            if self.pool.shrink(POOL_FLOOR) > 0 {
                release_free_memory();
            }
        }
        std::future::pending::<()>().await;
    }
}

/// A global allocator that gives every allocation of [`LARGE`] bytes or
/// more pages of its own, mapped when it is made and unmapped when it is
/// freed; smaller ones go to the system allocator.
///
/// The macOS allocator keeps freed blocks of this size in dirty, empty
/// regions for reuse and does not give them back, not even on
/// `malloc_zone_pressure_relief`: after a burst, the buffer pool could
/// free its idle blocks and the footprint would stay where it was. The
/// buffer pool's blocks are all this large and are reused through the
/// pool, so mapping them costs nothing on the data path.
#[derive(Clone, Copy, Debug, Default)]
pub struct LargeAllocator;

/// [`LargeAllocator`] from [`COMPACT_LARGE`] bytes on, for a process with a
/// hard memory limit (an iOS network extension). Under load the buffer pool
/// fills and the rest of the data in flight (frames, packets of 16 to 64
/// KiB) comes from the system allocator, which keeps those regions once
/// freed: in measurements the footprint crept to about twice
/// the live heap. With these mapped too, it stays near the live heap; the
/// extra mappings cost no measurable throughput.
#[derive(Clone, Copy, Debug, Default)]
pub struct CompactAllocator;

/// [`CompactAllocator`]'s threshold: one 16 KiB page on Apple silicon.
pub const COMPACT_LARGE: usize = 16 << 10;
/// Largest alignment the mapped path serves: pages are at least this
/// aligned on every platform.
const PAGE_ALIGN: usize = 4096;

/// Whether `layout` is served by mapping pages, from `from` bytes on.
fn mapped(from: usize, layout: std::alloc::Layout) -> bool {
    layout.size() >= from && layout.align() <= PAGE_ALIGN
}

/// `size` rounded up to whole pages.
fn pages(size: usize) -> usize {
    static PAGE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let mut page = PAGE.load(std::sync::atomic::Ordering::Relaxed);
    if page == 0 {
        page = system::page_size();
        PAGE.store(page, std::sync::atomic::Ordering::Relaxed);
    }
    size.div_ceil(page) * page
}

fn map(size: usize) -> *mut u8 {
    system::map(pages(size))
}

/// # Safety
/// `ptr` must come from [`map`] with the same `size`, and not be used
/// afterwards.
unsafe fn unmap(ptr: *mut u8, size: usize) {
    // SAFETY: the caller guarantees the range is exactly one mapping
    // made by `map`.
    unsafe { system::unmap(ptr, pages(size)) };
}

// SAFETY: forwards to `MapFrom` with the caller's guarantees.
unsafe impl std::alloc::GlobalAlloc for LargeAllocator {
    unsafe fn alloc(&self, layout: std::alloc::Layout) -> *mut u8 {
        // SAFETY: forwarded with the caller's guarantees.
        unsafe { MapFrom::<LARGE>.alloc(layout) }
    }
    unsafe fn alloc_zeroed(&self, layout: std::alloc::Layout) -> *mut u8 {
        // SAFETY: forwarded with the caller's guarantees.
        unsafe { MapFrom::<LARGE>.alloc_zeroed(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: std::alloc::Layout) {
        // SAFETY: forwarded with the caller's guarantees.
        unsafe { MapFrom::<LARGE>.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: std::alloc::Layout, new_size: usize) -> *mut u8 {
        // SAFETY: forwarded with the caller's guarantees.
        unsafe { MapFrom::<LARGE>.realloc(ptr, layout, new_size) }
    }
}

// SAFETY: forwards to `MapFrom` with the caller's guarantees.
unsafe impl std::alloc::GlobalAlloc for CompactAllocator {
    unsafe fn alloc(&self, layout: std::alloc::Layout) -> *mut u8 {
        // SAFETY: forwarded with the caller's guarantees.
        unsafe { MapFrom::<COMPACT_LARGE>.alloc(layout) }
    }
    unsafe fn alloc_zeroed(&self, layout: std::alloc::Layout) -> *mut u8 {
        // SAFETY: forwarded with the caller's guarantees.
        unsafe { MapFrom::<COMPACT_LARGE>.alloc_zeroed(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: std::alloc::Layout) {
        // SAFETY: forwarded with the caller's guarantees.
        unsafe { MapFrom::<COMPACT_LARGE>.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: std::alloc::Layout, new_size: usize) -> *mut u8 {
        // SAFETY: forwarded with the caller's guarantees.
        unsafe { MapFrom::<COMPACT_LARGE>.realloc(ptr, layout, new_size) }
    }
}

/// Maps every allocation of `FROM` bytes or more; the rest goes to the
/// system allocator.
struct MapFrom<const FROM: usize>;

// SAFETY: mapped allocations are page aligned, which satisfies every
// alignment `mapped` accepts, and fresh anonymous pages read as zeros;
// whether a block is mapped depends only on its layout, which the caller
// passes back unchanged, so every block is freed by the path that made it.
unsafe impl<const FROM: usize> std::alloc::GlobalAlloc for MapFrom<FROM> {
    unsafe fn alloc(&self, layout: std::alloc::Layout) -> *mut u8 {
        if mapped(FROM, layout) {
            map(layout.size())
        } else {
            // SAFETY: forwarded with the caller's guarantees.
            unsafe { std::alloc::System.alloc(layout) }
        }
    }
    unsafe fn alloc_zeroed(&self, layout: std::alloc::Layout) -> *mut u8 {
        if mapped(FROM, layout) {
            let ptr = map(layout.size());
            if !ptr.is_null() && layout.size() >= LARGE {
                // SAFETY: this is our fresh mapping.
                unsafe { system::advise_zeroed(ptr, pages(layout.size())) };
            }
            ptr
        } else {
            // SAFETY: forwarded with the caller's guarantees.
            unsafe { std::alloc::System.alloc_zeroed(layout) }
        }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: std::alloc::Layout) {
        if mapped(FROM, layout) {
            // SAFETY: a layout that maps was allocated by `map`.
            unsafe { unmap(ptr, layout.size()) }
        } else {
            // SAFETY: forwarded with the caller's guarantees.
            unsafe { std::alloc::System.dealloc(ptr, layout) }
        }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: std::alloc::Layout, new_size: usize) -> *mut u8 {
        // SAFETY: the caller guarantees `new_size` with this alignment is
        // a valid layout.
        let new =
            unsafe { std::alloc::Layout::from_size_align_unchecked(new_size, layout.align()) };
        match (mapped(FROM, layout), mapped(FROM, new)) {
            // SAFETY: forwarded with the caller's guarantees.
            (false, false) => unsafe { std::alloc::System.realloc(ptr, layout, new_size) },
            (true, true) if pages(layout.size()) == pages(new_size) => ptr,
            _ => {
                // SAFETY: `new` is valid (above); the old block is valid
                // for `layout.size()` bytes, the new one for `new_size`,
                // they do not overlap, and the old one is freed by the
                // path that made it.
                unsafe {
                    let moved = self.alloc(new);
                    if !moved.is_null() {
                        std::ptr::copy_nonoverlapping(ptr, moved, layout.size().min(new_size));
                        self.dealloc(ptr, layout);
                    }
                    moved
                }
            }
        }
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
mod process;
pub(crate) fn process_memory() -> Option<rivulet_control::types::ProcessMemory> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        process::read()
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        None
    }
}

/// Resident memory of this process in bytes, or zero where the platform
/// does not say.
pub(crate) fn resident_bytes() -> u64 {
    system::resident().unwrap_or(0)
}

#[cfg(all(test, target_os = "macos"))]
#[global_allocator]
static ALLOCATOR: LargeAllocator = LargeAllocator;

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod tests {
    use super::*;

    /// Held by the tests that measure the whole process's memory.
    static MEASURING: Mutex<()> = Mutex::new(());

    #[test]
    fn resident_memory_is_positive_and_grows_with_allocation() {
        let _measuring = MEASURING
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let before = resident_bytes();
        assert!(before > 0, "resident memory is measured");
        // Touch every page so it becomes resident.
        const SIZE: usize = 64 << 20;
        let mut block = vec![0u8; SIZE];
        for i in (0..SIZE).step_by(4096) {
            block[i] = i as u8 | 1;
        }
        let touched: u64 = block.iter().step_by(4096).map(|&b| u64::from(b)).sum();
        let after = resident_bytes();
        std::hint::black_box((touched, &block));
        assert!(
            after >= before + (SIZE as u64) / 2,
            "resident memory grew from {before} to {after} after touching {SIZE} bytes"
        );
    }

    /// Fills `pool` with `n` idle 64 KiB blocks.
    fn burst(pool: &BufPool, n: usize) {
        let blocks: Vec<_> = (0..n).map(|_| pool.allocate(0, 64 << 10, 0)).collect();
        drop(blocks);
    }

    #[tokio::test(start_paused = true)]
    async fn a_burst_is_given_back_while_traffic_goes_on() {
        let pool = BufPool::new(64 << 20);
        let keeper = PoolKeeper::new(pool.clone(), None);
        burst(&pool, 64);
        // Samples every second, with two blocks in use each time.
        for second in 1..=25 {
            tokio::time::sleep(Duration::from_secs(1)).await;
            drop((pool.allocate(0, 64 << 10, 0), pool.allocate(0, 64 << 10, 0)));
            keeper.tick();
            let idle = pool.stats().idle;
            match second {
                // The first trim, after 10 s, only starts the interval.
                ..20 => assert_eq!(idle, 64 << 16, "second {second}"),
                // The floor, and the two blocks the traffic keeps taking.
                _ => assert_eq!(idle, POOL_FLOOR + (2 << 16), "second {second}"),
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_resting_pool_is_given_back_after_the_quiet_spell() {
        let pool = BufPool::new(64 << 20);
        let keeper = PoolKeeper::new(pool.clone(), None);
        burst(&pool, 64);
        let rested = tokio::time::timeout(QUIET - Duration::from_millis(1), keeper.rest()).await;
        assert!(rested.is_err() && pool.stats().idle == 64 << 16);
        let _ = tokio::time::timeout(QUIET, keeper.rest()).await;
        assert_eq!(pool.stats().idle, POOL_FLOOR);
        // At the floor, resting sets no timer.
        let start = Instant::now();
        let never = tokio::time::timeout(Duration::from_secs(3600), keeper.rest()).await;
        assert!(never.is_err());
        assert_eq!(pool.stats().idle, POOL_FLOOR);
        assert!(start.elapsed() >= Duration::from_secs(3600));
    }

    #[tokio::test(start_paused = true)]
    async fn under_memory_pressure_the_floor_goes_too() {
        let pool = BufPool::new(64 << 20);
        let keeper = PoolKeeper::new(pool.clone(), None);
        burst(&pool, 64);
        let _ = tokio::time::timeout(QUIET, keeper.rest()).await;
        assert_eq!(pool.stats().idle, POOL_FLOOR);
        assert_eq!(keeper.relieve(), POOL_FLOOR);
        assert_eq!(pool.stats().idle, 0);
        // Blocks in use stay.
        let held = pool.allocate(0, 64 << 10, 0);
        assert_eq!(keeper.relieve(), 0);
        drop(held);
    }

    #[tokio::test(start_paused = true)]
    async fn near_the_limit_every_idle_block_goes_at_once() {
        static FOOTPRINT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        fn footprint() -> u64 {
            FOOTPRINT.load(std::sync::atomic::Ordering::Relaxed)
        }
        let pool = BufPool::new(64 << 20);
        let keeper = PoolKeeper::with_footprint(pool.clone(), Some((50 << 20, footprint)));
        burst(&pool, 64);
        FOOTPRINT.store(30 << 20, std::sync::atomic::Ordering::Relaxed);
        keeper.tick();
        assert_eq!(pool.stats().idle, 64 << 16, "below the pressure mark");
        FOOTPRINT.store(41 << 20, std::sync::atomic::Ordering::Relaxed);
        keeper.tick();
        assert_eq!(pool.stats().idle, 0, "everything idle, the floor too");
    }

    #[test]
    fn freed_pool_memory_goes_back_to_the_system() {
        const BLOCKS: usize = 1024;
        let _measuring = MEASURING
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let pool = BufPool::new(256 << 20);
        let before = resident_bytes();
        // A burst: 64 MiB of reads, every page touched.
        let mut blocks: Vec<_> = (0..BLOCKS).map(|_| pool.allocate(0, 64 << 10, 0)).collect();
        for buf in &mut blocks {
            for chunk in buf.spare_mut().chunks_mut(4096) {
                chunk[0] = 1;
            }
        }
        drop(blocks);
        let peak = resident_bytes();
        assert_eq!(pool.shrink(POOL_FLOOR), (BLOCKS << 16) - POOL_FLOOR);
        release_free_memory();
        let after = resident_bytes();
        eprintln!("before {before}, peak {peak}, after {after}");
        assert_eq!(pool.stats().idle, POOL_FLOOR);
        // Other tests of this binary run meanwhile, so only most of the
        // burst is expected back.
        let grown = peak.saturating_sub(before);
        assert!(grown >= 48 << 20, "the burst grew memory by {grown}");
        let returned = peak.saturating_sub(after);
        assert!(
            returned >= 48 << 20,
            "only {returned} of the burst went back (before {before}, peak {peak}, after {after})"
        );
    }

    #[test]
    fn large_allocations_round_trip_through_their_own_pages() {
        round_trip(&LargeAllocator, LARGE);
        round_trip(&CompactAllocator, COMPACT_LARGE);
    }

    /// Allocates, grows or shrinks across the threshold `from` and frees.
    fn round_trip(a: &impl std::alloc::GlobalAlloc, from: usize) {
        use std::alloc::Layout;
        for (size, grown) in [(from, 3 * from + 5), (from - 1, from + 1), (5 * from, 100)] {
            let layout = Layout::from_size_align(size, 8).unwrap();
            // SAFETY: the layout is valid and non-zero; every pointer is
            // used within its size and freed with its own layout.
            unsafe {
                let p = a.alloc_zeroed(layout);
                assert!(!p.is_null());
                let block = std::slice::from_raw_parts_mut(p, size);
                assert!(block.iter().all(|&b| b == 0));
                block.iter_mut().enumerate().for_each(|(i, b)| *b = i as u8);
                let q = a.realloc(p, layout, grown);
                assert!(!q.is_null());
                let kept = size.min(grown);
                let moved = std::slice::from_raw_parts(q, kept);
                assert!(moved.iter().enumerate().all(|(i, &b)| b == i as u8));
                a.dealloc(q, Layout::from_size_align(grown, 8).unwrap());
            }
        }
    }

    /// Asking the system allocator for relief does not fail.
    #[test]
    fn allocator_relief() {
        super::relieve_allocator();
    }
}
