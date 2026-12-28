//! Heap retained by the outbound hour table and peak allocations when
//! saving hours and merging them into days. The table at its
//! limits: 96 outbounds with flows in every stage and 128 tested ones,
//! each flow row with the largest transfer it can hold (the budget's
//! case), or a typical one (printed), and the shape's target rows; on the
//! desktop also the origin rows.
use std::{
    alloc::{GlobalAlloc, Layout, System},
    sync::atomic::{AtomicUsize, Ordering::Relaxed},
};

/// Most the running hour's table may keep in the phone shape, every row's
/// transfer at its largest.
const BUDGET: usize = 160 << 10;
/// The same in the desktop shape, which adds the origin rows and the visits
/// and keeps more targets.
const DESKTOP_BUDGET: usize = 336 << 10;
/// Most a save or a merge may take at a time in the phone shape (the
/// brief of A1: 512 KB).
const PEAK_BUDGET: usize = 512 << 10;
/// The same in the desktop shape.
const DESKTOP_PEAK_BUDGET: usize = 1536 << 10;

struct Counting;
static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);
// SAFETY: every call goes unchanged to `System`, which upholds the
// `GlobalAlloc` contract; the counters only add bookkeeping.
#[allow(unsafe_code)]
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: forwarded unchanged to the system allocator.
        let p = unsafe { System.alloc(layout) };
        if !p.is_null() {
            let live = LIVE.fetch_add(layout.size(), Relaxed) + layout.size();
            PEAK.fetch_max(live, Relaxed);
        }
        p
    }
    unsafe fn dealloc(&self, p: *mut u8, layout: Layout) {
        // SAFETY: `p` came from `alloc` with this layout.
        unsafe { System.dealloc(p, layout) };
        LIVE.fetch_sub(layout.size(), Relaxed);
    }
}
#[global_allocator]
static ALLOC: Counting = Counting;

fn kept(load: impl FnOnce() -> Box<dyn std::any::Any + Send>) -> usize {
    let before = LIVE.load(Relaxed);
    let full = load();
    let used = LIVE.load(Relaxed) - before;
    drop(full);
    used
}

/// One test, so that nothing else allocates meanwhile.
#[test]
fn the_hour_table_and_its_files_stay_within_their_heap_budgets() {
    let typical = kept(|| rivulet_engine::insight_hour_full_load(false, false));
    let largest = kept(|| rivulet_engine::insight_hour_full_load(true, false));
    eprintln!(
        "outbound hour table at its limits (phone): {typical} bytes with typical transfers, \
         {largest} with the largest"
    );
    assert!(largest <= BUDGET, "{largest} bytes over {BUDGET}");
    let desktop = kept(|| rivulet_engine::insight_hour_full_load(true, true));
    eprintln!("desktop, with the origin rows at their limits: {desktop} bytes");
    assert!(
        desktop <= DESKTOP_BUDGET,
        "{desktop} bytes over {DESKTOP_BUDGET}"
    );

    for (desktop, budget) in [(false, PEAK_BUDGET), (true, DESKTOP_PEAK_BUDGET)] {
        let dir = tempfile::tempdir().unwrap();
        let mut peak = 0;
        rivulet_engine::insight_hours_written(dir.path(), desktop, &mut |step| {
            let base = LIVE.load(Relaxed);
            PEAK.store(base, Relaxed);
            step();
            peak = peak.max(PEAK.load(Relaxed) - base);
        });
        let shape = if desktop { "desktop" } else { "phone" };
        eprintln!("saving and merging hours ({shape}): at most {peak} bytes at a time");
        assert!(peak <= budget, "{peak} bytes over {budget}");
    }
}
