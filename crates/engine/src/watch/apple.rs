//! Apple systems: kqueue vnode events on the files and their directories,
//! and the `com.apple.system.clock_set` notification (`notify(3)`) for the
//! wall clock.
use rustix::{
    event::kqueue::{self, Event, EventFilter, EventFlags, VnodeEvents},
    fs::{Mode, OFlags},
    io::Errno,
};
use std::{
    collections::BTreeSet,
    ffi::{CString, c_char, c_int},
    io,
    os::fd::{AsRawFd, OwnedFd, RawFd},
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::io::{Interest, unix::AsyncFd};

/// What counts as a change of a file or directory. A directory's `WRITE`
/// is an entry added, removed or renamed.
const VNODE_EVENTS: VnodeEvents = VnodeEvents::WRITE
    .union(VnodeEvents::EXTEND)
    .union(VnodeEvents::ATTRIBUTES)
    .union(VnodeEvents::DELETE)
    .union(VnodeEvents::RENAME)
    .union(VnodeEvents::REVOKE);

/// A kqueue and the descriptors it watches. The queue is declared first so
/// it is closed before them (kevent's safety condition below).
struct Queue {
    kq: AsyncFd<OwnedFd>,
    _watched: Vec<OwnedFd>,
}

pub(super) struct Files {
    queue: Option<Queue>,
}

impl Files {
    pub fn new() -> io::Result<Self> {
        // Fails here rather than at the first watch.
        drop(kqueue::kqueue()?);
        Ok(Self { queue: None })
    }

    /// A vnode event names an open file, not a path: a replaced file is a
    /// new one, so every watch starts with a new queue and newly opened
    /// files and directories.
    pub fn watch(&mut self, files: &BTreeSet<PathBuf>, dirs: &BTreeSet<PathBuf>) -> io::Result<()> {
        self.queue = None;
        let mut watched = Vec::new();
        for path in dirs.iter().chain(files) {
            match open(path) {
                Ok(fd) => watched.push(fd),
                Err(Errno::NOENT | Errno::NOTDIR) => {}
                Err(e) => return Err(e.into()),
            }
        }
        let kq = kqueue::kqueue()?;
        let changes: Vec<Event> = watched
            .iter()
            .map(|fd| {
                Event::new(
                    EventFilter::Vnode {
                        vnode: fd.as_raw_fd(),
                        flags: VNODE_EVENTS,
                    },
                    EventFlags::ADD | EventFlags::CLEAR,
                    std::ptr::null_mut(),
                )
            })
            .collect();
        let mut none: Vec<Event> = Vec::new();
        // SAFETY: the descriptors in `changes` are in `watched`, which the
        // `Queue` keeps open for as long as it keeps `kq`, and drops after it.
        unsafe { kqueue::kevent(&kq, &changes, &mut none, Some(Duration::ZERO)) }?;
        self.queue = Some(Queue {
            kq: super::readable(kq)?,
            _watched: watched,
        });
        Ok(())
    }

    pub async fn changed(&mut self) -> io::Result<()> {
        let Some(queue) = &mut self.queue else {
            return std::future::pending().await;
        };
        loop {
            let mut guard = queue.kq.readable().await?;
            let mut events: Vec<Event> = Vec::with_capacity(32);
            // SAFETY: as in `watch`: no descriptors are added here, and the
            // registered ones stay open while the queue exists.
            let seen = unsafe {
                kqueue::kevent(
                    guard.get_inner(),
                    &[],
                    rustix::buffer::spare_capacity(&mut events),
                    Some(Duration::ZERO),
                )
            }?;
            if seen == 0 {
                guard.clear_ready();
                continue;
            }
            return Ok(());
        }
    }
}

/// Opens `path` only to be told about it: `O_EVTONLY` does not keep its
/// volume from being unmounted.
fn open(path: &Path) -> Result<OwnedFd, Errno> {
    let flags =
        OFlags::from_bits_retain(libc::O_EVTONLY as u32) | OFlags::CLOEXEC | OFlags::NONBLOCK;
    rustix::fs::open(path, flags, Mode::empty())
}

// notify.h: the `notify(3)` interface of libSystem.
const NOTIFY_STATUS_OK: u32 = 0;
const CLOCK_SET: &str = "com.apple.system.clock_set";
unsafe extern "C" {
    fn notify_register_file_descriptor(
        name: *const c_char,
        notify_fd: *mut c_int,
        flags: c_int,
        out_token: *mut c_int,
    ) -> u32;
    fn notify_cancel(token: c_int) -> u32;
}

/// The descriptor `notify(3)` writes a token to; `notify_cancel` closes it.
struct NotifyFd(RawFd);
impl AsRawFd for NotifyFd {
    fn as_raw_fd(&self) -> RawFd {
        self.0
    }
}

pub(super) struct Clock {
    /// Always there until `drop`, which deregisters it before the token is
    /// cancelled (which closes it).
    fd: Option<AsyncFd<NotifyFd>>,
    token: c_int,
}

impl Clock {
    pub fn new() -> io::Result<Self> {
        let name = CString::new(CLOCK_SET).expect("no NUL");
        let mut fd: c_int = -1;
        let mut token: c_int = -1;
        // SAFETY: `name` is a NUL-terminated string and both out-pointers
        // point to live integers; flags 0 asks for a new descriptor.
        let status = unsafe {
            notify_register_file_descriptor(name.as_ptr(), &raw mut fd, 0, &raw mut token)
        };
        if status != NOTIFY_STATUS_OK {
            return Err(io::Error::other(format!(
                "notify_register_file_descriptor failed ({status})"
            )));
        }
        // Readiness is polled; the reads below must not block.
        // SAFETY: `fd` is the descriptor notify just opened for us and stays
        // open until `notify_cancel`.
        let borrowed = unsafe { std::os::fd::BorrowedFd::borrow_raw(fd) };
        let nonblocking = rustix::fs::fcntl_getfl(borrowed)
            .and_then(|f| rustix::fs::fcntl_setfl(borrowed, f | OFlags::NONBLOCK));
        let registered = nonblocking.map_err(io::Error::from).and_then(|()| {
            // SAFETY: the descriptor stays open, the same one, until
            // `notify_cancel` in `drop`, which drops the `AsyncFd` first.
            unsafe { AsyncFd::register_with_interest(NotifyFd(fd), Interest::READABLE) }
                .map_err(io::Error::from)
        });
        match registered {
            Ok(fd) => Ok(Self {
                fd: Some(fd),
                token,
            }),
            Err(e) => {
                // SAFETY: the token notify returned above, cancelled once.
                unsafe { notify_cancel(token) };
                Err(e)
            }
        }
    }

    pub async fn changed(&mut self) -> io::Result<()> {
        let mut buf = [0u8; 64];
        let Some(registered) = &self.fd else {
            return std::future::pending().await;
        };
        loop {
            let mut guard = registered.readable().await?;
            // SAFETY: the descriptor stays open until `notify_cancel` in
            // `drop`, which cannot run while `self` is borrowed here.
            let fd = unsafe { std::os::fd::BorrowedFd::borrow_raw(guard.get_inner().0) };
            let mut seen = false;
            loop {
                match rustix::io::read(fd, &mut buf) {
                    Ok(0) => break,
                    Ok(_) => seen = true,
                    Err(Errno::AGAIN) => {
                        guard.clear_ready();
                        break;
                    }
                    Err(Errno::INTR) => {}
                    Err(e) => return Err(e.into()),
                }
            }
            if seen {
                return Ok(());
            }
        }
    }
}

impl Drop for Clock {
    fn drop(&mut self) {
        drop(self.fd.take());
        // SAFETY: the token from `notify_register_file_descriptor`, cancelled
        // once, after the reactor let go of its descriptor.
        unsafe { notify_cancel(self.token) };
    }
}
