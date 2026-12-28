//! What the attention table and the fast criterion keep on the heap at
//! most, counted by the allocator: every subject followed, every item held
//! and as many keys ended within the cooldown, with the longest names.
//! The limit is for the iOS shape; nothing in them depends on the shape.
use std::{
    alloc::{GlobalAlloc, Layout, System},
    sync::atomic::{AtomicUsize, Ordering::Relaxed},
};

/// Most they may keep.
const BUDGET: usize = 32 << 10;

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

#[test]
fn the_table_and_the_criterion_stay_within_their_heap_budget() {
    let before = LIVE.load(Relaxed);
    let full = rivulet_engine::attention_full_load();
    let used = LIVE.load(Relaxed) - before;
    eprintln!("attention at full load: {used} bytes");
    assert!(used <= BUDGET, "{used} bytes over {BUDGET}");
    drop(full);
}
