//! epoll or kqueue, through `mio`.
use super::Ready;
use mio::{Events, Interest, Poll, Token, unix::SourceFd};
use rivulet_core::packet::Readiness;
use std::{io, os::fd::RawFd, sync::Arc, time::Duration};

pub(crate) use mio::Waker;

const DEVICE: Token = Token(0);
const WAKE: Token = Token(1);

pub(crate) struct Poller {
    poll: Poll,
    events: Events,
    device: Option<RawFd>,
}

impl Poller {
    pub(crate) fn new() -> io::Result<(Self, Arc<Waker>)> {
        let poll = Poll::new()?;
        let waker = Arc::new(Waker::new(poll.registry(), WAKE)?);
        let poller = Self {
            poll,
            events: Events::with_capacity(16),
            device: None,
        };
        Ok((poller, waker))
    }
    /// Watches a queue in place of the previous one.
    pub(crate) fn watch(&mut self, readiness: Readiness<'_>) -> io::Result<()> {
        self.unwatch();
        let fd = readiness.raw_fd();
        self.poll.registry().register(
            &mut SourceFd(&fd),
            DEVICE,
            Interest::READABLE | Interest::WRITABLE,
        )?;
        self.device = Some(fd);
        Ok(())
    }
    /// Stops watching the queue. Call it while the queue is still open.
    pub(crate) fn unwatch(&mut self) {
        if let Some(fd) = self.device.take() {
            let _ = self.poll.registry().deregister(&mut SourceFd(&fd));
        }
    }
    pub(crate) fn wait(&mut self, timeout: Option<Duration>) -> io::Result<Ready> {
        self.poll.poll(&mut self.events, timeout)?;
        let mut ready = Ready::default();
        for event in self.events.iter().filter(|e| e.token() == DEVICE) {
            ready.readable |= event.is_readable() || event.is_read_closed();
            ready.writable |= event.is_writable();
        }
        Ok(ready)
    }
}
