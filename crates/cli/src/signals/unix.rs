use super::Sig;
use crate::Failure;
use tokio::signal::unix::{SignalKind, signal};

impl Sig {
    pub fn name(self) -> &'static str {
        match self {
            Self::Hup => "SIGHUP",
            Self::Int => "SIGINT",
            Self::Term => "SIGTERM",
        }
    }
}

pub(crate) struct Signals {
    hup: tokio::signal::unix::Signal,
    int: tokio::signal::unix::Signal,
    term: tokio::signal::unix::Signal,
}
impl Signals {
    pub fn new() -> Result<Self, Failure> {
        let install = |kind| {
            signal(kind).map_err(|e| Failure::new(format!("cannot install signal handlers: {e}")))
        };
        Ok(Self {
            hup: install(SignalKind::hangup())?,
            int: install(SignalKind::interrupt())?,
            term: install(SignalKind::terminate())?,
        })
    }
    pub async fn next(&mut self) -> Sig {
        tokio::select! {
            _ = self.hup.recv() => Sig::Hup,
            _ = self.int.recv() => Sig::Int,
            _ = self.term.recv() => Sig::Term,
        }
    }
}

/// Ctrl+C alone, noted from this call on.
pub(crate) fn interrupt() -> Result<tokio::signal::unix::Signal, Failure> {
    signal(SignalKind::interrupt()).map_err(|e| Failure::new(format!("cannot watch SIGINT: {e}")))
}
