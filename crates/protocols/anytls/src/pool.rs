//! Idle sessions kept for reuse (`docs/protocol.md`, "复用").
//!
//! A session carries one stream at a time. When its stream ends without
//! a session error it comes back here; a new stream takes the newest idle
//! session (the highest sequence number). Every `idle_session_check_interval`
//! the sessions idle for at least `idle_session_timeout` are closed, except
//! the newest `min_idle_session` of them.
use crate::session::Session;
use std::{
    collections::BTreeMap,
    fmt,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::time::Instant;

/// When idle sessions are closed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IdleOptions {
    /// Period of the check.
    pub check_interval: Duration,
    /// Sessions idle at least this long are closed by the check.
    pub timeout: Duration,
    /// The newest this many idle sessions are kept whatever their age.
    pub min_idle: usize,
}

struct Idle {
    session: Arc<Session>,
    since: Instant,
}

/// The idle sessions of one client.
pub(crate) struct Pool {
    idle: Mutex<BTreeMap<u64, Idle>>,
    /// Every session not yet closed, to retire them on invalidation.
    live: Mutex<Vec<Weak<Session>>>,
    options: IdleOptions,
    closed: AtomicBool,
}

impl fmt::Debug for Pool {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Pool")
            .field("idle", &self.idle.lock().unwrap().len())
            .field("options", &self.options)
            .finish_non_exhaustive()
    }
}

impl Pool {
    pub(crate) fn new(options: IdleOptions) -> Self {
        Self {
            idle: Mutex::default(),
            live: Mutex::default(),
            options,
            closed: AtomicBool::new(false),
        }
    }

    pub(crate) fn options(&self) -> IdleOptions {
        self.options
    }

    /// Records a new session.
    pub(crate) fn register(&self, session: &Arc<Session>) {
        let mut live = self.live.lock().unwrap();
        live.retain(|s| s.strong_count() > 0);
        live.push(Arc::downgrade(session));
    }

    /// Takes the newest usable idle session.
    pub(crate) fn checkout(&self) -> Option<Arc<Session>> {
        loop {
            let (_, entry) = self.idle.lock().unwrap().pop_last()?;
            if entry.session.usable() {
                return Some(entry.session);
            }
            entry.session.close();
        }
    }

    /// Keeps a session whose stream ended.
    pub(crate) fn checkin(&self, session: Arc<Session>) {
        if self.closed.load(Ordering::Acquire) || !session.usable() {
            session.close();
            return;
        }
        let seq = session.seq();
        self.idle.lock().unwrap().insert(
            seq,
            Idle {
                session,
                since: Instant::now(),
            },
        );
        // A close racing with the insertion must not leave the session here.
        if self.closed.load(Ordering::Acquire) {
            self.drain();
        }
    }

    /// One periodic check.
    pub(crate) fn check(&self) {
        let expired: Vec<Arc<Session>> = {
            let mut idle = self.idle.lock().unwrap();
            let keep: Vec<u64> = idle
                .iter()
                .rev()
                .filter(|(_, e)| e.session.usable())
                .take(self.options.min_idle)
                .map(|(seq, _)| *seq)
                .collect();
            let remove: Vec<u64> = idle
                .iter()
                .filter(|(seq, e)| {
                    !e.session.usable()
                        || (!keep.contains(seq) && e.since.elapsed() >= self.options.timeout)
                })
                .map(|(seq, _)| *seq)
                .collect();
            remove
                .into_iter()
                .filter_map(|seq| idle.remove(&seq).map(|e| e.session))
                .collect()
        };
        for session in expired {
            session.close();
        }
    }

    fn drain(&self) {
        let idle = std::mem::take(&mut *self.idle.lock().unwrap());
        for (_, entry) in idle {
            entry.session.close();
        }
    }

    /// Closes the idle sessions and keeps the ones in use from being reused,
    /// for example after the network changed.
    pub(crate) fn invalidate(&self) {
        let live: Vec<_> = self
            .live
            .lock()
            .unwrap()
            .iter()
            .filter_map(Weak::upgrade)
            .collect();
        for session in live {
            session.retire();
        }
        self.drain();
    }

    /// Stops keeping sessions.
    pub(crate) fn close(&self) {
        self.closed.store(true, Ordering::Release);
        self.invalidate();
    }

    /// Number of idle sessions.
    #[cfg(test)]
    pub(crate) fn idle_count(&self) -> usize {
        self.idle.lock().unwrap().len()
    }

    /// Sequence numbers of the idle sessions, oldest first.
    #[cfg(test)]
    pub(crate) fn idle_seqs(&self) -> Vec<u64> {
        self.idle.lock().unwrap().keys().copied().collect()
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        self.closed.store(true, Ordering::Release);
        self.drain();
    }
}
