//! The service process keeps the creating adapter and LockFileEx handles.
//! Each kernel holds a pipe for as long as it needs a resource. Closing the
//! last pipe, even on a crash, lets the service drop the handle.
use super::{device::identifier, wintun::Adapter};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs::File,
    io,
    path::Path,
    sync::{Arc, OnceLock, Weak},
};

/// A kernel's request to its service.
#[derive(Debug, Serialize, Deserialize)]
pub enum LeaseRequest {
    /// Create or retain a Wintun adapter.
    Adapter {
        /// Interface alias.
        name: String,
        /// Requires the service to own it already.
        adopt: bool,
    },
    /// Lock or retain the journal in the service's state directory.
    Journal {
        /// Requires the service to own it already.
        adopt: bool,
    },
}

type Acquire = fn(LeaseRequest) -> io::Result<File>;
static OWNER: OnceLock<Acquire> = OnceLock::new();

/// Installs the transport to the owning supervisor in a service kernel.
pub fn set_windows_owner(acquire: Acquire) {
    OWNER.set(acquire).expect("one supervisor per process");
}

pub(crate) fn acquire(request: LeaseRequest) -> io::Result<Option<File>> {
    OWNER.get().map(|call| call(request)).transpose()
}

/// Handles retained by service kernels. Access is serialized by the supervisor.
#[derive(Debug, Default)]
pub struct WindowsOwner {
    adapters: HashMap<String, Weak<Adapter>>,
    journal: Weak<File>,
}

/// A service-side lease, dropped on pipe EOF.
#[derive(Debug)]
pub struct WindowsLease {
    _adapter: Option<Arc<Adapter>>,
    _lock: Option<Arc<File>>,
}
impl WindowsOwner {
    /// Process a request over an authenticated connection from a kernel.
    pub fn retain(&mut self, state: &Path, request: LeaseRequest) -> io::Result<WindowsLease> {
        let mut lease = WindowsLease {
            _adapter: None,
            _lock: None,
        };
        match request {
            LeaseRequest::Adapter { name, adopt } => {
                self.adapters.retain(|_, v| v.strong_count() != 0);
                let adapter = if adopt {
                    self.adapters
                        .get(&name)
                        .and_then(Weak::upgrade)
                        .ok_or(io::ErrorKind::NotFound)?
                } else {
                    if self.adapters.contains_key(&name) {
                        return Err(io::ErrorKind::AlreadyExists.into());
                    }
                    let adapter = Arc::new(Adapter::create(&name, identifier(&name))?);
                    self.adapters.insert(name, Arc::downgrade(&adapter));
                    adapter
                };
                lease._adapter = Some(adapter);
            }
            LeaseRequest::Journal { adopt } => {
                let lock = if adopt {
                    self.journal.upgrade().ok_or(io::ErrorKind::NotFound)?
                } else {
                    let file = crate::journal::lock_file(state).map_err(io::Error::other)?;
                    let file = Arc::new(file);
                    self.journal = Arc::downgrade(&file);
                    file
                };
                lease._lock = Some(lock);
            }
        }
        Ok(lease)
    }
}
