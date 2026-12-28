//! What a flow's queue costs while nothing is in it: a phone or a busy
//! resolver has thousands of UDP sessions, most of them with a packet or two.
use rivulet_core::datagram::Datagram;
use rivulet_netstack::handoff::{InboxReceiver, InboxSender, inbox};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    sync::atomic::{AtomicUsize, Ordering},
};

struct Counting;
static LIVE: AtomicUsize = AtomicUsize::new(0);

// SAFETY: every call goes to the system allocator, which upholds the
// `GlobalAlloc` contract; the counter only adds bookkeeping.
#[allow(unsafe_code)]
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        LIVE.fetch_add(layout.size(), Ordering::Relaxed);
        // SAFETY: the caller's contract is passed on unchanged.
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
        // SAFETY: the caller's contract is passed on unchanged.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

#[test]
fn an_empty_inbox_reserves_little() {
    let before = LIVE.load(Ordering::Relaxed);
    let inboxes: Vec<(InboxSender<Datagram>, InboxReceiver<Datagram>)> =
        (0..1000).map(|_| inbox(256)).collect();
    let each = (LIVE.load(Ordering::Relaxed) - before) / inboxes.len();
    assert!(each < 2048, "{each} bytes");
}
