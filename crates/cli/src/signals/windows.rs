//! Console events (Ctrl+C, closing the window, shutting down) and, for a
//! process without a console, two named events other processes with the
//! rights of this one can set.
use super::Sig;
use crate::Failure;
use rivulet_windows::event::{Event, Watch};
use std::{io, sync::Arc};
use tokio::{signal::windows, sync::Notify};

impl Sig {
    pub fn name(self) -> &'static str {
        match self {
            Self::Hup => "reload request",
            Self::Int => "Ctrl+C",
            Self::Term => "stop request",
        }
    }
}

/// An event object as a future.
struct Request {
    set: Arc<Notify>,
    _watch: Watch,
}
impl Request {
    fn new(name: &str) -> io::Result<Self> {
        let set = Arc::new(Notify::new());
        let notify = set.clone();
        Ok(Self {
            set,
            _watch: Watch::repeated(Event::named(name)?.into(), move || notify.notify_one())?,
        })
    }
}

fn stop_name(pid: u32) -> String {
    format!("Local\\rivulet-stop-{pid}")
}

fn reload_name(pid: u32) -> String {
    format!("Local\\rivulet-reload-{pid}")
}

/// Asks the daemon or supervisor `pid` of this session to stop.
pub(crate) fn request_stop(pid: u32) -> io::Result<()> {
    Event::open(&stop_name(pid))?.set();
    Ok(())
}

/// Asks the daemon or supervisor `pid` of this session to read its
/// configuration again.
pub(crate) fn request_reload(pid: u32) -> io::Result<()> {
    Event::open(&reload_name(pid))?.set();
    Ok(())
}

/// [`request_reload`] for this process.
pub(crate) fn reload_self() {
    let _ = request_reload(std::process::id());
}

/// Stops this process as [`request_stop`] would.
pub(crate) fn stop_self() {
    let _ = request_stop(std::process::id());
}

pub(crate) struct Signals {
    ctrl_c: windows::CtrlC,
    ctrl_break: windows::CtrlBreak,
    close: windows::CtrlClose,
    shutdown: windows::CtrlShutdown,
    stop: Request,
    reload: Request,
}
impl Signals {
    pub fn new() -> Result<Self, Failure> {
        let new = || -> io::Result<Self> {
            let pid = std::process::id();
            Ok(Self {
                ctrl_c: windows::ctrl_c()?,
                ctrl_break: windows::ctrl_break()?,
                close: windows::ctrl_close()?,
                shutdown: windows::ctrl_shutdown()?,
                stop: Request::new(&stop_name(pid))?,
                reload: Request::new(&reload_name(pid))?,
            })
        };
        new().map_err(|e| Failure::new(format!("cannot install signal handlers: {e}")))
    }
    pub async fn next(&mut self) -> Sig {
        tokio::select! {
            _ = self.ctrl_c.recv() => Sig::Int,
            _ = self.ctrl_break.recv() => Sig::Int,
            // The system gives a few seconds after these two.
            _ = self.close.recv() => Sig::Term,
            _ = self.shutdown.recv() => Sig::Term,
            () = self.stop.set.notified() => Sig::Term,
            () = self.reload.set.notified() => Sig::Hup,
        }
    }
}

/// Ctrl+C alone, noted from this call on.
pub(crate) fn interrupt() -> Result<windows::CtrlC, Failure> {
    windows::ctrl_c().map_err(|e| Failure::new(format!("cannot watch Ctrl+C: {e}")))
}
