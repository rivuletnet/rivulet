//! Waiting for a UDP socket as the runtime does it.
use std::{
    io,
    ops::Deref,
    task::{Context, Poll, ready},
};
use tokio::{io::Interest, net::UdpSocket};

/// A UDP socket with one reader and any number of writers.
#[derive(Debug)]
pub(crate) struct Socket(UdpSocket);

impl Socket {
    pub(crate) fn new(socket: std::net::UdpSocket) -> io::Result<Self> {
        UdpSocket::from_std(socket).map(Self)
    }

    /// Receives with `recv`, or waits until it can.
    pub(crate) fn poll_recv(
        &self,
        cx: &mut Context<'_>,
        mut recv: impl FnMut(&UdpSocket) -> io::Result<usize>,
    ) -> Poll<io::Result<usize>> {
        loop {
            ready!(self.0.poll_recv_ready(cx))?;
            match self.0.try_io(Interest::READABLE, || recv(&self.0)) {
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                result => return Poll::Ready(result),
            }
        }
    }

    /// Sends with `send`, which may meet a full buffer.
    pub(crate) fn try_send<T>(&self, send: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
        self.0.try_io(Interest::WRITABLE, send)
    }

    /// Waits until the buffer may have room.
    pub(crate) async fn writable(&self) -> io::Result<()> {
        self.0.writable().await
    }
}

impl Deref for Socket {
    type Target = UdpSocket;

    fn deref(&self) -> &UdpSocket {
        &self.0
    }
}
