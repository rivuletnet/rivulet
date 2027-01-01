//! The local control socket: a Unix socket, or a named pipe on Windows.
//! Who may connect is decided here; what they say is the same everywhere.
#[cfg_attr(unix, path = "local/unix.rs")]
#[cfg_attr(windows, path = "local/windows.rs")]
mod imp;

#[cfg(unix)]
pub(crate) use imp::send_with_file;
#[cfg(windows)]
pub use imp::system_pipe_instance;
pub(crate) use imp::{Listener, ReadHalf, WriteHalf, connect, recv};
#[cfg(windows)]
pub(crate) use imp::{file_access, is_local};
