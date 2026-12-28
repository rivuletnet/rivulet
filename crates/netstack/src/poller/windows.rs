//! Event objects: the queue's and the waker's.
use super::Ready;
use rivulet_core::packet::Readiness;
use rivulet_windows::event::{Event, Waiter};
use std::{
    io,
    os::windows::io::{AsHandle, OwnedHandle},
    sync::Arc,
    time::Duration,
};

#[derive(Debug)]
pub(crate) struct Waker(Event);

impl Waker {
    pub(crate) fn wake(&self) -> io::Result<()> {
        self.0.set();
        Ok(())
    }
}

pub(crate) struct Poller {
    waiter: Waiter,
    waker: Arc<Waker>,
    device: Option<OwnedHandle>,
}

impl Poller {
    pub(crate) fn new() -> io::Result<(Self, Arc<Waker>)> {
        let waker = Arc::new(Waker(Event::auto_reset()?));
        let poller = Self {
            waiter: Waiter::new()?,
            waker: waker.clone(),
            device: None,
        };
        Ok((poller, waker))
    }
    /// Watches a queue in place of the previous one.
    pub(crate) fn watch(&mut self, readiness: Readiness<'_>) -> io::Result<()> {
        let Readiness::Event(event) = readiness;
        self.device = Some(event.try_clone_to_owned()?);
        Ok(())
    }
    /// Stops watching the queue.
    pub(crate) fn unwatch(&mut self) {
        self.device = None;
    }
    pub(crate) fn wait(&mut self, timeout: Option<Duration>) -> io::Result<Ready> {
        let waker = self.waker.0.as_handle();
        let index = match &self.device {
            // The device first: a wait reports only one event, and the loop
            // drains its mailboxes after every wait anyway. A waker's event
            // left signalled ends the next wait at once.
            Some(device) => self.waiter.wait(&[device.as_handle(), waker], timeout)?,
            None => self.waiter.wait(&[waker], timeout)?.map(|_| 1),
        };
        let device = index == Some(0);
        Ok(Ready {
            readable: device,
            writable: device,
        })
    }
}
