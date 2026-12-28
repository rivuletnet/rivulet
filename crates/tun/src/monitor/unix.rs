//! Waiting on the routing socket and a pipe.
use super::Wait;
use crate::{error::Error, sys};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use std::io::{self, Read, Write};

/// Dropping it wakes the thread with end of file; writing to it makes the
/// thread re-read the routes.
#[derive(Debug)]
pub(super) struct Wake(io::PipeWriter);

impl Wake {
    pub(super) fn wake(&self) {
        let _ = (&self.0).write(&[1]);
    }
}

pub(super) struct Waiter(io::PipeReader);

impl Waiter {
    pub(super) fn new() -> Result<(Self, Wake), Error> {
        let (woken, wake) = io::pipe().map_err(Error::at("create the monitor wake pipe"))?;
        rustix::fs::fcntl_setfl(&wake, rustix::fs::OFlags::NONBLOCK)
            .map_err(Error::at("set O_NONBLOCK"))?;
        Ok((Self(woken), Wake(wake)))
    }
    /// Waits for either; without a routing socket, at most a second.
    pub(super) fn wait(&mut self, events: Option<&mut sys::RouteEvents>) -> Wait {
        let retry = Timespec {
            tv_sec: 1,
            tv_nsec: 0,
        };
        let mut fds = [
            PollFd::new(&self.0, PollFlags::IN),
            PollFd::new(&self.0, PollFlags::IN),
        ];
        let count = if let Some(socket) = &events {
            fds[1] = PollFd::new(socket, PollFlags::IN);
            2
        } else {
            1
        };
        match poll(&mut fds[..count], events.is_none().then_some(&retry)) {
            Ok(_) => {}
            Err(rustix::io::Errno::INTR) => return Wait::Again,
            Err(_) => return Wait::Stopped,
        }
        let wake_ready = !fds[0].revents().is_empty();
        let event_flags = fds[1].revents();
        if wake_ready {
            let mut buf = [0u8; 64];
            match self.0.read(&mut buf) {
                Ok(0) => return Wait::Stopped,
                Ok(_) => {}
                Err(err) if err.kind() == io::ErrorKind::Interrupted => return Wait::Again,
                Err(_) => return Wait::Stopped,
            }
        }
        if let Some(socket) = events
            && !event_flags.is_empty()
            && (event_flags.intersects(PollFlags::HUP | PollFlags::ERR | PollFlags::NVAL)
                || socket.drain().is_err())
        {
            return Wait::Failed;
        }
        Wait::Changed
    }
}
