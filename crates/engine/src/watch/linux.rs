//! Linux and Android: inotify on the directories, and a timer the kernel
//! cancels when the wall clock is set (`TFD_TIMER_CANCEL_ON_SET`).
use rustix::{
    fs::inotify::{self, CreateFlags, WatchFlags},
    io::Errno,
    time::{
        Itimerspec, TimerfdClockId, TimerfdFlags, TimerfdTimerFlags, Timespec, timerfd_create,
        timerfd_settime,
    },
};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    os::fd::OwnedFd,
    path::PathBuf,
};
use tokio::io::unix::AsyncFd;

/// What a directory watch reports: entries written, created, removed,
/// renamed or changed in their attributes, and the directory itself going
/// away. Opening and reading are not changes.
const DIR_EVENTS: WatchFlags = WatchFlags::CLOSE_WRITE
    .union(WatchFlags::MODIFY)
    .union(WatchFlags::ATTRIB)
    .union(WatchFlags::CREATE)
    .union(WatchFlags::DELETE)
    .union(WatchFlags::MOVED_FROM)
    .union(WatchFlags::MOVED_TO)
    .union(WatchFlags::DELETE_SELF)
    .union(WatchFlags::MOVE_SELF)
    .union(WatchFlags::ONLYDIR);

pub(super) struct Files {
    fd: AsyncFd<OwnedFd>,
    /// Watch descriptors by directory.
    watches: BTreeMap<PathBuf, i32>,
}

impl Files {
    pub fn new() -> io::Result<Self> {
        let fd = inotify::init(CreateFlags::NONBLOCK | CreateFlags::CLOEXEC)?;
        Ok(Self {
            fd: super::readable(fd)?,
            watches: BTreeMap::new(),
        })
    }

    /// A directory watch also reports what happens to the files in it, so
    /// only the directories are watched.
    pub fn watch(
        &mut self,
        _files: &BTreeSet<PathBuf>,
        dirs: &BTreeSet<PathBuf>,
    ) -> io::Result<()> {
        let fd = self.fd.get_ref();
        self.watches.retain(|dir, wd| {
            let keep = dirs.contains(dir);
            if !keep {
                // Gone already when the directory was removed.
                let _ = inotify::remove_watch(fd, *wd);
            }
            keep
        });
        for dir in dirs {
            // Adding an existing watch again gives the same descriptor;
            // a directory that was replaced gets a new one.
            match inotify::add_watch(fd, dir, DIR_EVENTS) {
                Ok(wd) => {
                    self.watches.insert(dir.clone(), wd);
                }
                // Not there yet: its parent would have to be followed; the
                // next configuration change looks again.
                Err(Errno::NOENT | Errno::NOTDIR) => {
                    self.watches.remove(dir);
                }
                Err(e) => return Err(e.into()),
            }
        }
        Ok(())
    }

    pub async fn changed(&mut self) -> io::Result<()> {
        let mut buf = [0u8; 4096];
        loop {
            let mut guard = self.fd.readable().await?;
            let mut seen = false;
            loop {
                match rustix::io::read(guard.get_inner(), &mut buf) {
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

pub(super) struct Clock {
    fd: AsyncFd<OwnedFd>,
}

impl Clock {
    pub fn new() -> io::Result<Self> {
        let fd = timerfd_create(
            TimerfdClockId::Realtime,
            TimerfdFlags::NONBLOCK | TimerfdFlags::CLOEXEC,
        )?;
        arm(&fd)?;
        Ok(Self {
            fd: super::readable(fd)?,
        })
    }

    pub async fn changed(&mut self) -> io::Result<()> {
        let mut buf = [0u8; 8];
        loop {
            let mut guard = self.fd.readable().await?;
            match rustix::io::read(guard.get_inner(), &mut buf) {
                // The clock was set: the timer was cancelled. Arm it again
                // for the next time.
                Err(Errno::CANCELED) => {
                    arm(guard.get_inner())?;
                    return Ok(());
                }
                Err(Errno::AGAIN) => guard.clear_ready(),
                Err(Errno::INTR) => {}
                // Expired: centuries from now.
                Ok(_) => arm(guard.get_inner())?,
                Err(e) => return Err(e.into()),
            }
        }
    }
}

/// Ten years from now, in seconds since the epoch.
fn far_ahead() -> i64 {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    i64::try_from(now).unwrap_or(0) + 10 * 365 * 86_400
}

/// Sets the timer to a moment far in the future, to be cancelled when the
/// wall clock is set.
fn arm(fd: &OwnedFd) -> io::Result<()> {
    let zero = Timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    timerfd_settime(
        fd,
        TimerfdTimerFlags::ABSTIME | TimerfdTimerFlags::CANCEL_ON_SET,
        &Itimerspec {
            it_interval: zero,
            it_value: Timespec {
                tv_sec: far_ahead(),
                tv_nsec: 0,
            },
        },
    )?;
    Ok(())
}
