//! Connected loopback datagrams, in both directions. Only the currently
//! serving kernel can write Wintun; the retiring stack sends its replies here.
use rivulet_core::{buf::Buf, fd::OwnedFd, packet::Readiness};
use rivulet_windows::{
    event::{Event, Waiter},
    socket,
};
use socket2::SockRef;
use std::{
    io,
    net::UdpSocket,
    os::windows::io::{AsHandle, AsSocket},
    time::Duration,
};

#[derive(Debug)]
pub(crate) struct Peer {
    // Loopback ports alone cannot authenticate the sender (a port can
    // be rebound on process death before the pipe reports EOF).
    pub(crate) token: [u8; 16],
    socket: UdpSocket,
    readable: Event,
}

impl Peer {
    pub fn pair() -> io::Result<(Self, Self)> {
        let a = UdpSocket::bind(("127.0.0.1", 0))?;
        let b = UdpSocket::bind(("127.0.0.1", 0))?;
        a.connect(b.local_addr()?)?;
        b.connect(a.local_addr()?)?;
        let mut token = [0; 16];
        rivulet_tls::crypto::random(&mut token);
        Ok((Self::adopt(a.into(), token)?, Self::adopt(b.into(), token)?))
    }
    pub fn adopt(fd: OwnedFd, token: [u8; 16]) -> io::Result<Self> {
        let socket = UdpSocket::from(fd);
        if !socket.peer_addr()?.ip().is_loopback() || !socket.local_addr()?.ip().is_loopback() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let readable = Event::auto_reset()?;
        socket.set_nonblocking(true)?;
        let _ = SockRef::from(&socket).set_recv_buffer_size(4 << 20);
        socket::ignore_unreachable_peers(socket.as_socket())?;
        socket::notify_readable(socket.as_socket(), &readable)?;
        Ok(Self {
            token,
            socket,
            readable,
        })
    }
    pub fn readiness(&self) -> Readiness<'_> {
        Readiness::Event(self.readable.as_handle())
    }
    pub fn send(&self, parts: &[io::IoSlice<'_>]) -> io::Result<()> {
        SockRef::from(&self.socket).send_vectored(parts).map(|_| ())
    }
    pub fn recv(&self, buf: &mut Buf) -> io::Result<()> {
        loop {
            let n = self.socket.recv(buf.spare_mut())?;
            if buf.spare_mut()[..n].starts_with(&self.token) {
                buf.commit(n);
                buf.advance(self.token.len());
                return Ok(());
            }
        }
    }
    pub fn wait(&self, waiter: &Waiter) -> io::Result<()> {
        waiter
            .wait(
                &[self.readable.as_handle()],
                Some(Duration::from_millis(50)),
            )
            .map(|_| ())
    }
    // Wintun has only one queue. The multi-queue dispatcher is never used.
    pub fn set_blocking(&self, _: Duration) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }
    pub fn recv_blocking(&self, _: &mut [u8]) -> io::Result<usize> {
        Err(io::ErrorKind::Unsupported.into())
    }
}

impl From<Peer> for OwnedFd {
    fn from(peer: Peer) -> Self {
        peer.socket.into()
    }
}
