//! What a diagnostic report takes on the heap at most, in the iOS shape,
//! counted by the allocator: a whole report, page by page, over an hour
//! of heavy use in the timeline (500 flows every five minutes).
mod support;
use rivulet_control::{
    Handler,
    methods::{Reply, Request},
    types::InsightReportQuery,
};
use serde_json::json;
use std::{
    alloc::{GlobalAlloc, Layout, System},
    sync::atomic::{AtomicUsize, Ordering::Relaxed},
};
use support::*;

/// Most a page of a report may take (the brief: 1 MB).
const BUDGET: usize = 1 << 20;
/// Flows every five minutes.
const PER_SLOT: usize = 500;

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

#[tokio::test]
async fn a_report_of_a_heavy_hour_stays_within_its_heap_budget() {
    let config = json!({
        "nodes": [{"type": "fake", "name": "a", "label": "a", "mode": "ok"}],
        "final": "a",
    })
    .to_string();
    let f = start_with_listener(&config, |o| o.ios_shape = true).await;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    rivulet_engine::timeline_heavy_hour(&f.dir.path().join("state"), now, PER_SLOT);
    let mut query = InsightReportQuery::default();
    let (mut pages, mut lines, mut bytes, mut flows, mut peak) = (0, 0, 0, 0, 0);
    loop {
        let base = LIVE.load(Relaxed);
        PEAK.store(base, Relaxed);
        let Ok(Reply::InsightReportMethod(page)) =
            f.engine.handle(Request::InsightReportMethod(query)).await
        else {
            panic!("insight.report failed")
        };
        peak = peak.max(PEAK.load(Relaxed) - base);
        pages += 1;
        lines += page.lines.len();
        bytes += page.lines.iter().map(String::len).sum::<usize>();
        flows += page
            .lines
            .iter()
            .filter(|l| l.contains("\"kind\":\"flow\""))
            .count();
        match page.next {
            Some(next) => {
                query = InsightReportQuery {
                    after: Some(next),
                    ..Default::default()
                }
            }
            None => break,
        }
    }
    println!(
        "{pages} pages, {lines} lines, {bytes} bytes, {flows} flows: at most {peak} bytes a page"
    );
    assert_eq!(flows, 2000, "the newest flows are kept");
    assert!(peak <= BUDGET, "{peak} bytes over {BUDGET}");
}
