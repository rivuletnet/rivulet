//! The conversation between the two processes.
#[cfg_attr(unix, path = "channel/unix.rs")]
#[cfg_attr(windows, path = "channel/windows.rs")]
mod imp;

pub use imp::Channel;
