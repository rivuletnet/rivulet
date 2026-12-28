//! Owned and borrowed descriptors of kernel sockets.
//!
//! On Unix these are the standard library's file descriptors. Windows keeps
//! sockets apart from other handles, so there they stand for sockets only;
//! code that works on sockets uses the same names on every system.
#[cfg(unix)]
pub use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd, RawFd};
#[cfg(windows)]
pub use std::os::windows::io::{
    BorrowedSocket as BorrowedFd, OwnedSocket as OwnedFd, RawSocket as RawFd,
};

/// Borrows the socket under a value.
#[cfg(windows)]
pub trait AsFd {
    /// The socket.
    fn as_fd(&self) -> BorrowedFd<'_>;
}
#[cfg(windows)]
impl<T: std::os::windows::io::AsSocket> AsFd for T {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.as_socket()
    }
}
/// The raw socket under a value.
#[cfg(windows)]
pub trait AsRawFd {
    /// The raw socket.
    fn as_raw_fd(&self) -> RawFd;
}
#[cfg(windows)]
impl<T: std::os::windows::io::AsRawSocket> AsRawFd for T {
    fn as_raw_fd(&self) -> RawFd {
        self.as_raw_socket()
    }
}
