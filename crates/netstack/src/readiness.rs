//! Readiness for packet queues that are not kernel devices, so the stack can
//! wait for them like for a real one.
#[cfg_attr(unix, path = "readiness/unix.rs")]
#[cfg_attr(windows, path = "readiness/windows.rs")]
mod imp;

pub(crate) use imp::Signals;
