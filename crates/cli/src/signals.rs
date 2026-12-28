//! What tells the daemon and the supervisor to stop or to read the
//! configuration again.
#[cfg_attr(unix, path = "signals/unix.rs")]
#[cfg_attr(windows, path = "signals/windows.rs")]
mod imp;

pub(crate) use imp::{Signals, interrupt};
#[cfg(windows)]
pub(crate) use imp::{reload_self, request_reload, request_stop, stop_self};

#[derive(Clone, Copy, Debug)]
pub(crate) enum Sig {
    Hup,
    Int,
    Term,
}
