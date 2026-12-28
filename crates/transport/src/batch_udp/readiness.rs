//! Waiting for a UDP socket on Linux without a wakeup for each datagram.
//!
//! While one worker of the runtime handles datagrams, another waits for
//! events. The runtime would register the socket so that each datagram that
//! arrives, and each one the system has finished sending, is such an event:
//! the second worker wakes up only to find the first at work, and the sender
//! pays for waking it. Here the socket reports one event, and no other until
//! the reader has found it empty, as a network card does for its driver.
use rustix::event::epoll::{self, CreateFlags, EventData, EventFlags};
use std::{
    io,
    net::UdpSocket,
    ops::Deref,
    os::fd::{AsRawFd, OwnedFd},
    sync::atomic::{AtomicBool, Ordering},
    task::{Context, Poll, ready},
};
use tokio::io::{Interest, unix::AsyncFd};

/// A UDP socket with one reader and any number of writers.
#[derive(Debug)]
pub(crate) struct Socket {
    /// Holds the event of the socket, which then takes no more.
    events: AsyncFd<OwnedFd>,
    /// The event came, and the socket was not found empty since.
    readable: AtomicBool,
    /// A send met a full buffer.
    full: AtomicBool,
    socket: UdpSocket,
}

const EVENT: EventFlags = EventFlags::IN.union(EventFlags::ONESHOT);

fn watch<T: AsRawFd>(owner: T, interest: Interest) -> io::Result<AsyncFd<T>> {
    // SAFETY: both types passed here own their descriptor, never change it,
    // and close it when dropped.
    #[allow(unsafe_code)]
    let watched = unsafe { AsyncFd::register_with_interest(owner, interest) };
    Ok(watched?)
}

impl Socket {
    pub(crate) fn new(socket: UdpSocket) -> io::Result<Self> {
        socket.set_nonblocking(true)?;
        let events = epoll::create(CreateFlags::CLOEXEC)?;
        epoll::add(&events, &socket, EventData::new_u64(0), EVENT)?;
        Ok(Self {
            events: watch(events, Interest::READABLE)?,
            readable: AtomicBool::new(false),
            full: AtomicBool::new(false),
            socket,
        })
    }

    /// Receives with `recv`, or waits until it can.
    pub(crate) fn poll_recv(
        &self,
        cx: &mut Context<'_>,
        mut recv: impl FnMut(&UdpSocket) -> io::Result<usize>,
    ) -> Poll<io::Result<usize>> {
        loop {
            if !self.readable.load(Ordering::Relaxed) {
                let mut event = ready!(self.events.poll_read_ready(cx))?;
                // Takes the event, after which the socket reports no other.
                let mut taken = [const { std::mem::MaybeUninit::uninit() }; 1];
                epoll::wait(&self.events, &mut taken, Some(&Default::default()))?;
                event.clear_ready();
                self.readable.store(true, Ordering::Relaxed);
            }
            match recv(&self.socket) {
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    self.readable.store(false, Ordering::Relaxed);
                    // Reports at once what arrived since.
                    epoll::modify(&self.events, &self.socket, EventData::new_u64(0), EVENT)?;
                }
                result => return Poll::Ready(result),
            }
        }
    }

    /// Sends with `send`, which may meet a full buffer.
    pub(crate) fn try_send<T>(&self, send: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
        send().inspect_err(|error| {
            if error.kind() == io::ErrorKind::WouldBlock {
                self.full.store(true, Ordering::Relaxed);
            }
        })
    }

    /// Waits until the buffer has room, if the last send found none.
    pub(crate) async fn writable(&self) -> io::Result<()> {
        if self.full.load(Ordering::Relaxed) {
            // Registered for this wait only: every datagram sent would be an
            // event otherwise.
            let socket = watch(self.socket.try_clone()?, Interest::WRITABLE)?;
            socket.writable().await?.retain_ready();
            self.full.store(false, Ordering::Relaxed);
        }
        Ok(())
    }
}

impl Deref for Socket {
    type Target = UdpSocket;

    fn deref(&self) -> &UdpSocket {
        &self.socket
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustix::event::{PollFd, PollFlags};
    use std::{future::poll_fn, time::Duration};

    fn pair() -> (Socket, UdpSocket) {
        let socket = Socket::new(UdpSocket::bind("127.0.0.1:0").unwrap()).unwrap();
        let peer = UdpSocket::bind("127.0.0.1:0").unwrap();
        peer.connect(socket.local_addr().unwrap()).unwrap();
        (socket, peer)
    }

    async fn receive(socket: &Socket) -> u32 {
        let mut number = [0; 4];
        let receive = poll_fn(|cx| socket.poll_recv(cx, |socket| socket.recv(&mut number)));
        let received = tokio::time::timeout(Duration::from_secs(5), receive).await;
        assert_eq!(received.expect("a datagram is reported").unwrap(), 4);
        u32::from_le_bytes(number)
    }

    /// Whether the runtime would see an event.
    fn has_event(socket: &Socket) -> bool {
        let mut events = [PollFd::new(&socket.events, PollFlags::IN)];
        rustix::event::poll(&mut events, Some(&Default::default())).unwrap() != 0
    }

    #[tokio::test]
    async fn a_busy_socket_causes_no_events() {
        let (socket, peer) = pair();
        for round in 0..3u32 {
            peer.send(&round.to_le_bytes()).unwrap();
            assert!(has_event(&socket));
            assert_eq!(receive(&socket).await, round);
            for number in 0..5u32 {
                peer.send(&number.to_le_bytes()).unwrap();
                assert!(!has_event(&socket), "its reader is at work");
            }
            for number in 0..5 {
                assert_eq!(receive(&socket).await, number);
            }
            let empty = poll_fn(|cx| {
                Poll::Ready(
                    socket
                        .poll_recv(cx, |socket| socket.recv(&mut []))
                        .is_pending(),
                )
            });
            assert!(empty.await);
        }
    }

    #[tokio::test]
    async fn every_datagram_is_reported_whenever_it_comes() {
        const COUNT: u32 = 20_000;
        let (socket, peer) = pair();
        let (read, wait) = std::sync::mpsc::channel();
        let sender = std::thread::spawn(move || {
            for number in 0..COUNT {
                peer.send(&number.to_le_bytes()).unwrap();
                // Never more than a few are under way; often the last one is
                // read while the next one is sent.
                if number % 7 >= 4 {
                    while wait.recv().unwrap() < number {}
                }
            }
        });
        for number in 0..COUNT {
            assert_eq!(receive(&socket).await, number);
            let _ = read.send(number);
        }
        sender.join().unwrap();
    }

    #[tokio::test]
    async fn waits_for_room_only_after_a_full_buffer() {
        let (socket, _peer) = pair();
        let blocked = || Err::<(), _>(io::Error::from(io::ErrorKind::WouldBlock));
        socket.writable().await.unwrap();
        for _ in 0..2 {
            assert!(socket.try_send(blocked).is_err());
            assert!(socket.full.load(Ordering::Relaxed));
            socket.writable().await.unwrap();
            assert!(!socket.full.load(Ordering::Relaxed));
        }
    }
}
