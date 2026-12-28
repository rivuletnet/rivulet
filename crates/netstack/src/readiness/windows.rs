//! One event object for both directions.
use rivulet_core::packet::Readiness;
use rivulet_windows::event::Event;
use std::{io, os::windows::io::AsHandle};

/// The event behind one end's readiness, signalled when packets arrive for
/// the end or its outgoing direction has room again. Nothing clears it but
/// the wait it ends, so a signal is never lost to a race with the other
/// direction; the wait may only find that there is nothing to do.
#[derive(Debug)]
pub(crate) struct Signals(Event);

impl Signals {
    pub(crate) fn new() -> io::Result<Self> {
        Event::auto_reset().map(Self)
    }
    pub(crate) fn readiness(&self) -> Readiness<'_> {
        Readiness::Event(self.0.as_handle())
    }
    pub(crate) fn signal_readable(&self) {
        self.0.set();
    }
    pub(crate) fn clear_readable(&self) {}
    pub(crate) fn block_writable(&self) {}
    pub(crate) fn unblock_writable(&self) {
        self.0.set();
    }
}
