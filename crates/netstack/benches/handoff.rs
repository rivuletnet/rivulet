//! What handing work between the stack's event-loop thread and tokio costs.
//!
//! It bears on whether the stack keeps dedicated threads, and measures:
//!
//! - **ping-pong**: the loop hands a batch to a task, which hands it back;
//!   the round trip includes two cross-thread wake-ups, from a parked state
//!   on both sides;
//! - **stream**: the loop pushes batches as fast as the task drains them,
//!   waking it once per batch;
//! - **same thread**: the same queues without crossing threads, and a
//!   `VecDeque`, as baselines.
//!
//! Items have the size of a [`Datagram`]. Each scenario reports wall time and
//! process CPU time per item; CPU time counts both threads.
//!
//! `cargo bench -p rivulet-netstack --bench handoff`. Without `--bench` it
//! runs a few iterations as a smoke test.
//!
//! It drives the queues with `mio` and reads the process CPU clock, so it
//! runs on Unix only.
#[cfg(unix)]
#[path = "handoff/unix.rs"]
mod unix;

fn main() {
    #[cfg(unix)]
    unix::main();
}
