//! A Unix socket pair driven by hand, which epoll and kqueue watch like a
//! real device.
use rivulet_core::packet::Readiness;
use std::{
    io::{self, Read, Write},
    os::{fd::AsFd, unix::net::UnixStream},
};

/// The two Unix sockets behind one end's readiness.
///
/// `poll` is what the end exposes. Readable: a token written to `ctl` while
/// the end has packets to receive. Not writable: junk written into `poll`
/// until it would block, while the end's outgoing direction is full; draining
/// it from `ctl` makes `poll` writable again.
#[derive(Debug)]
pub(crate) struct Signals {
    poll: UnixStream,
    ctl: UnixStream,
}
impl Signals {
    pub(crate) fn new() -> io::Result<Self> {
        let (poll, ctl) = UnixStream::pair()?;
        poll.set_nonblocking(true)?;
        ctl.set_nonblocking(true)?;
        Ok(Self { poll, ctl })
    }
    pub(crate) fn readiness(&self) -> Readiness<'_> {
        Readiness::Fd(self.poll.as_fd())
    }
    pub(crate) fn signal_readable(&self) {
        // One byte fits in any empty socket buffer; failure leaves the token
        // missing, which only delays the wake-up to the next signal.
        let _ = (&self.ctl).write(&[1]);
    }
    pub(crate) fn clear_readable(&self) {
        drain(&self.poll);
    }
    pub(crate) fn block_writable(&self) {
        let junk = [0u8; 16 * 1024];
        while matches!((&self.poll).write(&junk), Ok(n) if n > 0) {}
    }
    pub(crate) fn unblock_writable(&self) {
        drain(&self.ctl);
    }
}
fn drain(mut socket: &UnixStream) {
    let mut sink = [0u8; 16 * 1024];
    while matches!(socket.read(&mut sink), Ok(n) if n > 0) {}
}
