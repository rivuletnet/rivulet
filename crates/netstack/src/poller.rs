//! What the stack's thread waits on: its packet queue's readiness and a waker
//! other threads use.
#[cfg_attr(unix, path = "poller/unix.rs")]
#[cfg_attr(windows, path = "poller/windows.rs")]
mod imp;

pub(crate) use imp::{Poller, Waker};

/// What a wait found about the queue. Readiness is edge-triggered: it is
/// reported once and can be stale.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Ready {
    /// Packets may have arrived.
    pub readable: bool,
    /// The queue may take packets again.
    pub writable: bool,
}
