//! A Unix datagram socket: one datagram is one packet.
use rivulet_core::{buf::Buf, packet::Readiness};
use std::{
    io,
    os::{
        fd::{AsFd, OwnedFd},
        unix::net::UnixDatagram,
    },
    time::Duration,
};

/// Socket buffers: a super-packet is up to 64 KiB, and on macOS a datagram
/// cannot exceed the send buffer.
const SOCKET_BUFFER: usize = 4 << 20;

/// One end of the pair: the new process sends on one, the old one receives
/// on the other.
#[derive(Debug)]
pub(crate) struct Peer(UnixDatagram);

impl Peer {
    pub fn pair() -> io::Result<(Self, Self)> {
        let (a, b) = UnixDatagram::pair()?;
        Ok((Self::prepare(a)?, Self::prepare(b)?))
    }
    /// The end another process handed over.
    pub fn adopt(fd: OwnedFd) -> io::Result<Self> {
        Self::prepare(fd.into())
    }
    /// Non-blocking, with large buffers.
    fn prepare(socket: UnixDatagram) -> io::Result<Self> {
        socket.set_nonblocking(true)?;
        // Best effort: the system may cap the sizes.
        let _ = rustix::net::sockopt::set_socket_send_buffer_size(&socket, SOCKET_BUFFER);
        let _ = rustix::net::sockopt::set_socket_recv_buffer_size(&socket, SOCKET_BUFFER);
        Ok(Self(socket))
    }
    pub fn readiness(&self) -> Readiness<'_> {
        Readiness::Fd(self.0.as_fd())
    }
    /// Sends one datagram made of `parts`, without waiting.
    pub fn send(&self, parts: &[io::IoSlice<'_>]) -> io::Result<()> {
        rustix::net::sendmsg(
            &self.0,
            parts,
            &mut rustix::net::SendAncillaryBuffer::default(),
            rustix::net::SendFlags::DONTWAIT,
        )?;
        Ok(())
    }
    /// Receives one datagram into the room `buf` has, without waiting.
    pub fn recv(&self, buf: &mut Buf) -> io::Result<()> {
        let n = loop {
            match rustix::net::recv(&self.0, buf.spare_mut(), rustix::net::RecvFlags::DONTWAIT) {
                Ok((n, _)) => break n,
                Err(rustix::io::Errno::INTR) => continue,
                Err(e) => return Err(e.into()),
            }
        };
        buf.commit(n);
        Ok(())
    }
    /// Lets [`Peer::recv_blocking`] wait, for up to `timeout`.
    pub fn set_blocking(&self, timeout: Duration) -> io::Result<()> {
        self.0.set_nonblocking(false)?;
        self.0.set_read_timeout(Some(timeout))
    }
    pub fn recv_blocking(&self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.recv(buf)
    }
}

impl From<Peer> for OwnedFd {
    fn from(peer: Peer) -> Self {
        peer.0.into()
    }
}
