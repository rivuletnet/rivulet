//! Idle connections kept for serial reuse (`specs/snell.md`, "连接复用").
//!
//! A connection returns here once its logical connection ended cleanly in
//! both directions. While it waits, a watcher task drops it if the server
//! sends anything or closes it, or once it has been idle too long.
use crate::conn::Conn;
use rivulet_core::cancel::CancellationToken;
use std::{
    collections::VecDeque,
    fmt,
    future::poll_fn,
    sync::{Arc, Mutex, Weak},
    task::{Context, Poll, Waker},
    time::Duration,
};
use tokio::time::Instant;

/// How many idle connections an outbound keeps, newest first.
pub const MAX_IDLE: usize = 8;
/// How long an idle connection is kept.
pub const IDLE_TIMEOUT: Duration = Duration::from_secs(60);

type Slot = Arc<Mutex<Option<Conn>>>;

struct Idle {
    slot: Slot,
    since: Instant,
    watcher: tokio::task::JoinHandle<()>,
}

impl Drop for Idle {
    fn drop(&mut self) {
        // Checkout replaces the socket's read waker. Without cancellation
        // the old watcher would sleep until its timeout on every reuse,
        // or keep an evicted connection alive after it left the pool.
        self.watcher.abort();
    }
}

/// The idle connections of one outbound.
pub(crate) struct Pool {
    idle: Mutex<VecDeque<Idle>>,
    max_idle: usize,
    idle_timeout: Duration,
    cancel: CancellationToken,
}

impl fmt::Debug for Pool {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Pool")
            .field("idle", &self.idle.lock().unwrap().len())
            .finish_non_exhaustive()
    }
}

/// Whether an idle connection is still usable: nothing buffered or pending
/// from the server, and the server has not closed it.
fn healthy(conn: &mut Conn) -> bool {
    if conn.reader.has_input() {
        return false;
    }
    let mut cx = Context::from_waker(Waker::noop());
    conn.reader.lower.as_mut().poll_recv(&mut cx).is_pending()
}

impl Pool {
    pub(crate) fn new(
        cancel: &CancellationToken,
        max_idle: usize,
        idle_timeout: Duration,
    ) -> Arc<Self> {
        Arc::new(Self {
            idle: Mutex::default(),
            max_idle,
            idle_timeout,
            cancel: cancel.child_token(),
        })
    }

    /// Takes the most recently returned usable connection.
    pub(crate) fn checkout(&self) -> Option<Conn> {
        let mut idle = self.idle.lock().unwrap();
        while let Some(entry) = idle.pop_back() {
            if entry.since.elapsed() >= self.idle_timeout {
                continue;
            }
            let Some(mut conn) = entry.slot.lock().unwrap().take() else {
                continue;
            };
            if healthy(&mut conn) {
                return Some(conn);
            }
        }
        None
    }

    /// Number of idle connections, including ones a watcher is about to drop.
    #[cfg(test)]
    pub(crate) fn idle_count(&self) -> usize {
        self.idle
            .lock()
            .unwrap()
            .iter()
            .filter(|e| e.slot.lock().unwrap().is_some())
            .count()
    }

    /// Keeps a connection whose logical connection ended cleanly.
    pub(crate) fn checkin(self: &Arc<Self>, conn: Conn) {
        if self.cancel.is_cancelled() || self.max_idle == 0 {
            return;
        }
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let slot: Slot = Arc::new(Mutex::new(Some(conn)));
        let mut idle = self.idle.lock().unwrap();
        idle.retain(|e| e.slot.lock().unwrap().is_some());
        while idle.len() >= self.max_idle {
            idle.pop_front();
        }
        let watcher = runtime.spawn(watch(
            Arc::downgrade(self),
            slot.clone(),
            self.idle_timeout,
            self.cancel.clone(),
        ));
        idle.push_back(Idle {
            slot,
            since: Instant::now(),
            watcher,
        });
    }

    /// Forgets the idle connections (the network changed under them). A
    /// connection checked in later ended cleanly after the change, so it
    /// is kept as usual.
    pub(crate) fn clear(&self) {
        self.idle.lock().unwrap().clear();
    }

    /// Drops every idle connection and stops keeping new ones.
    pub(crate) fn close(&self) {
        self.cancel.cancel();
        self.idle.lock().unwrap().clear();
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

// Drops the idle connection in `slot` when the server sends anything or
// closes it, when it has been idle for `timeout`, or when the pool closes.
// Returns early once the connection was checked out.
async fn watch(pool: Weak<Pool>, slot: Slot, timeout: Duration, cancel: CancellationToken) {
    let readable = poll_fn(|cx| {
        let mut guard = slot.lock().unwrap();
        let Some(conn) = guard.as_mut() else {
            return Poll::Ready(());
        };
        match conn.reader.lower.as_mut().poll_recv(cx) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(_) => Poll::Ready(()),
        }
    });
    tokio::select! {
        _ = readable => {}
        _ = tokio::time::sleep(timeout) => {}
        _ = cancel.cancelled() => {}
    }
    slot.lock().unwrap().take();
    if let Some(pool) = pool.upgrade() {
        pool.idle
            .lock()
            .unwrap()
            .retain(|e| !Arc::ptr_eq(&e.slot, &slot));
    }
}
