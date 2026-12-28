//! The socket packets are passed on during an upgrade.
#[cfg_attr(unix, path = "peer/unix.rs")]
#[cfg_attr(windows, path = "peer/windows.rs")]
mod imp;

pub(crate) use imp::Peer;
