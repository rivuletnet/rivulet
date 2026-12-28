//! Waiting on two event objects: the change notifications' and the owner's.
use super::Wait;
use crate::{error::Error, sys};
use rivulet_windows::event::{Event, Waiter as Events};
use std::{
    os::windows::io::AsHandle,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

#[derive(Debug)]
struct Shared {
    event: Event,
    stopped: AtomicBool,
}

/// Dropping it ends the thread.
#[derive(Debug)]
pub(super) struct Wake(Arc<Shared>);

impl Wake {
    pub(super) fn wake(&self) {
        self.0.event.set();
    }
}
impl Drop for Wake {
    fn drop(&mut self) {
        self.0.stopped.store(true, Ordering::Release);
        self.0.event.set();
    }
}

pub(super) struct Waiter {
    shared: Arc<Shared>,
    events: Events,
}

impl Waiter {
    pub(super) fn new() -> Result<(Self, Wake), Error> {
        let shared = Arc::new(Shared {
            event: Event::auto_reset().map_err(Error::at("create the monitor's event"))?,
            stopped: AtomicBool::new(false),
        });
        let events = Events::new().map_err(Error::at("create the monitor's timer"))?;
        Ok((
            Self {
                shared: shared.clone(),
                events,
            },
            Wake(shared),
        ))
    }
    /// Waits for either; without notifications, at most a second.
    pub(super) fn wait(&mut self, notifications: Option<&mut sys::RouteEvents>) -> Wait {
        let own = self.shared.event.as_handle();
        let result = match &notifications {
            Some(events) => self.events.wait(&[own, events.as_handle()], None),
            None => self.events.wait(&[own], Some(Duration::from_secs(1))),
        };
        if result.is_err() || self.shared.stopped.load(Ordering::Acquire) {
            return Wait::Stopped;
        }
        Wait::Changed
    }
}
