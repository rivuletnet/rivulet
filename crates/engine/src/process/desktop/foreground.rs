//! Foreground lookups against simulated socket tables.
use super::{Owners, ProcessIdentity, Socket, socket_rank};
use crate::process::{LOOKUP_TIMEOUT, ProcessLookup, foreground::ReadTable, tests::socket};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
    mpsc,
};
use std::time::Duration;
use tokio::sync::Notify;

fn lookup(read: ReadTable) -> ProcessLookup {
    let mut lookup = ProcessLookup::default();
    let shared = Arc::get_mut(&mut lookup.shared).unwrap();
    shared.tcp.read = Some(read.clone());
    shared.udp.read = Some(read);
    lookup
}

fn identity(pid: u32) -> ProcessIdentity {
    ProcessIdentity {
        pid: Some(pid),
        ..Default::default()
    }
}

#[tokio::test(start_paused = true)]
async fn one_read_per_protocol_preserves_endpoints_and_ambiguity() {
    let first = socket(1000);
    let mut second = first;
    second.destination.set_port(8443);
    let ambiguous = socket(1001);
    let udp = Socket {
        protocol: 17,
        ..first
    };
    let reads = Arc::new(Mutex::new(Vec::new()));
    let counted = reads.clone();
    let lookup = lookup(Arc::new(move |wanted| {
        let protocol = wanted[0].protocol;
        assert!(wanted.iter().all(|socket| socket.protocol == protocol));
        counted.lock().unwrap().push((protocol, wanted.len()));
        let rows = [
            (first, 1),
            (second, 2),
            (ambiguous, 3),
            (ambiguous, 4),
            (udp, 5),
        ];
        wanted
            .iter()
            .map(|&socket| {
                let mut owners = Owners::new();
                for (row, pid) in rows {
                    if row.protocol == protocol
                        && let Some(rank) = socket_rank(socket, row.source, row.destination)
                    {
                        owners.add(rank, pid);
                    }
                }
                owners.finish(socket).map(identity)
            })
            .collect()
    }));
    let (a, b, c, d, e, f) = tokio::join!(
        lookup.observe(first, None),
        lookup.observe(second, None),
        lookup.observe(ambiguous, None),
        lookup.observe(socket(1002), None),
        lookup.observe(udp, None),
        lookup.observe(udp, None),
    );
    assert_eq!(a.result.as_ref().unwrap().pid, Some(1));
    assert_eq!(b.result.as_ref().unwrap().pid, Some(2));
    assert_eq!(c.result.as_ref().unwrap_err(), &"process_owner_ambiguous");
    assert_eq!(d.result.as_ref().unwrap_err(), &"process_owner_not_found");
    assert_eq!(e.result.as_ref().unwrap().pid, Some(5));
    assert_eq!(f.result.as_ref().unwrap().pid, Some(5));
    let mut reads = reads.lock().unwrap();
    reads.sort_unstable();
    assert_eq!(*reads, [(6, 4), (17, 2)]);
    assert_eq!(lookup.counts(), (6, 2, 0));
}

#[tokio::test(start_paused = true)]
async fn a_slow_read_keeps_its_slot_but_not_the_next_owner_of_the_port() {
    let reads = Arc::new(AtomicUsize::new(0));
    let counted = reads.clone();
    let started = Arc::new(Notify::new());
    let reading = started.clone();
    let (release, wait) = mpsc::channel();
    let wait = Mutex::new(wait);
    let lookup = lookup(Arc::new(move |sockets| {
        let version = counted.fetch_add(1, Ordering::Relaxed);
        if version == 0 {
            reading.notify_one();
            wait.lock().unwrap().recv().unwrap();
        }
        vec![Ok(identity(version as u32 + 1)); sockets.len()]
    }));

    let held = lookup.slots.acquire_many(4).await.unwrap();
    let observe = || {
        let lookup = lookup.clone();
        tokio::spawn(async move { lookup.observe(socket(1000), None).await })
    };
    let early = observe();
    tokio::task::yield_now().await;
    tokio::time::advance(LOOKUP_TIMEOUT / 2).await;
    let late = observe();
    tokio::task::yield_now().await;
    drop(held);
    started.notified().await;
    // Pass the deadline even if the timer wheel rounds it up to a millisecond.
    tokio::time::advance(LOOKUP_TIMEOUT / 2 + Duration::from_millis(1)).await;
    let early = early.await.unwrap();
    assert_eq!(
        early.result.as_ref().unwrap_err(),
        &"process_lookup_timeout"
    );
    assert_eq!(early.elapsed_ms, 251);
    assert!(!late.is_finished());
    assert_eq!(lookup.slots.available_permits(), 3);

    let reused = observe().await.unwrap();
    assert_eq!(reused.result.as_ref().unwrap().pid, Some(2));
    release.send(()).unwrap();
    let late = late.await.unwrap();
    assert_eq!(late.result.as_ref().unwrap().pid, Some(1));
    assert_eq!(late.elapsed_ms, 126);
    assert_eq!(reads.load(Ordering::Relaxed), 2);
    assert_eq!(lookup.counts(), (3, 1, 0));
}

#[tokio::test(start_paused = true)]
async fn queries_that_expire_or_are_cancelled_while_waiting_skip_the_read() {
    let lookup = lookup(Arc::new(|sockets| {
        assert_eq!(sockets.len(), 1);
        assert_eq!(sockets[0].source.port(), 1002);
        vec![Ok(identity(2))]
    }));
    let held = lookup.slots.acquire_many(4).await.unwrap();
    let expired = lookup.observe(socket(1000), None).await;
    assert_eq!(
        expired.result.as_ref().unwrap_err(),
        &"process_lookup_timeout"
    );
    let cancelled = {
        let lookup = lookup.clone();
        tokio::spawn(async move { lookup.observe(socket(1001), None).await })
    };
    tokio::task::yield_now().await;
    cancelled.abort();
    assert!(cancelled.await.unwrap_err().is_cancelled());
    drop(held);
    let live = lookup.observe(socket(1002), None).await;
    assert_eq!(live.result.as_ref().unwrap().pid, Some(2));
    assert_eq!(lookup.counts(), (3, 1, 0));
}
