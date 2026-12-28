//! Heap the traffic history keeps with all 35 days of hours, against 48
//! hours of traffic, and the size of its two files, for one, a typical
//! and a busy number of outbounds in each point.
use std::{
    alloc::{GlobalAlloc, Layout, System},
    sync::atomic::{AtomicUsize, Ordering::Relaxed},
};

/// Most the whole history may keep with 8 outbounds in every point.
const BUDGET: usize = 512 << 10;
/// Most the file of hours may take with 8 outbounds in every hour.
const DISK_BUDGET: u64 = 1 << 20;

struct Counting;
static LIVE: AtomicUsize = AtomicUsize::new(0);
// SAFETY: every call goes unchanged to `System`, which upholds the
// `GlobalAlloc` contract; the counter only adds bookkeeping.
#[allow(unsafe_code)]
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: forwarded unchanged to the system allocator.
        let p = unsafe { System.alloc(layout) };
        if !p.is_null() {
            LIVE.fetch_add(layout.size(), Relaxed);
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

/// One test, so that nothing else allocates meanwhile.
#[test]
fn the_hours_of_35_days_stay_within_their_budgets() {
    let kept = |hours, outbounds| {
        let before = LIVE.load(Relaxed);
        let full = rivulet_engine::traffic_hours_full_load(hours, outbounds, None);
        let kept = LIVE.load(Relaxed) - before;
        drop(full);
        kept
    };
    for outbounds in [1, 8, 32] {
        let two_days = kept(48, outbounds);
        let kept = kept(35 * 24 + 1, outbounds);
        let dir = tempfile::tempdir().unwrap();
        drop(rivulet_engine::traffic_hours_full_load(
            35 * 24 + 1,
            outbounds,
            Some(dir.path()),
        ));
        let size = |name: &str| std::fs::metadata(dir.path().join(name)).unwrap().len();
        let (hours, quarters) = (size("traffic-hours.json"), size("traffic.json"));
        eprintln!(
            "{outbounds} outbounds a point: {kept} bytes in memory ({two_days} after 48 hours), \
             traffic-hours.json {hours} bytes, traffic.json {quarters} bytes"
        );
        if outbounds <= 8 {
            assert!(kept <= BUDGET, "{kept} bytes over {BUDGET}");
            assert!(hours <= DISK_BUDGET, "{hours} bytes over {DISK_BUDGET}");
        }
    }
}
