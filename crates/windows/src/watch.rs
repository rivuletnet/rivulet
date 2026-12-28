//! Changes in directories.
use crate::{
    event::{Callback, Registration},
    fs::path_text,
};
use std::{io, path::Path, sync::Arc};
use windows_sys::Win32::{
    Foundation::{HANDLE, INVALID_HANDLE_VALUE},
    Storage::FileSystem::{
        FILE_NOTIFY_CHANGE_DIR_NAME, FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE,
        FILE_NOTIFY_CHANGE_SIZE, FindCloseChangeNotification, FindFirstChangeNotificationW,
        FindNextChangeNotification,
    },
};

/// Calls back once when something in a directory is created, removed,
/// renamed or written, and again after each [`DirWatch::rearm`]. What
/// happened in between is reported by the next call. Directories below it
/// do not count.
pub struct DirWatch {
    change: HANDLE,
    wait: Option<Registration>,
    callback: Arc<Callback>,
}
// SAFETY: the handle may be used from any thread; the rest is `Send`.
unsafe impl Send for DirWatch {}
// SAFETY: as above; nothing changes through a shared reference.
unsafe impl Sync for DirWatch {}

impl std::fmt::Debug for DirWatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DirWatch").finish_non_exhaustive()
    }
}

impl DirWatch {
    /// Watches `dir`. `callback` runs on a thread of the system's pool and
    /// must not block.
    pub fn new(dir: &Path, callback: impl Fn() + Send + Sync + 'static) -> io::Result<Self> {
        let name = path_text(dir)?;
        // SAFETY: a NUL-terminated path; the result is checked.
        let change = unsafe {
            FindFirstChangeNotificationW(
                name.as_ptr(),
                0,
                FILE_NOTIFY_CHANGE_FILE_NAME
                    | FILE_NOTIFY_CHANGE_DIR_NAME
                    | FILE_NOTIFY_CHANGE_SIZE
                    | FILE_NOTIFY_CHANGE_LAST_WRITE,
            )
        };
        if change == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        let mut watch = Self {
            change,
            wait: None,
            callback: Arc::new(callback),
        };
        watch.register()?;
        Ok(watch)
    }

    /// Asks for the next call. Fails when the directory is gone.
    pub fn rearm(&mut self) -> io::Result<()> {
        self.wait = None;
        // SAFETY: a change notification handle this value owns.
        if unsafe { FindNextChangeNotification(self.change) } == 0 {
            return Err(io::Error::last_os_error());
        }
        self.register()
    }

    fn register(&mut self) -> io::Result<()> {
        let callback = self.callback.clone();
        // SAFETY: `change` is closed in the drop, after the wait's end.
        let wait = unsafe { Registration::new(self.change, true, Box::new(move || callback())) };
        self.wait = Some(wait?);
        Ok(())
    }
}

impl Drop for DirWatch {
    fn drop(&mut self) {
        self.wait = None;
        // SAFETY: a change notification handle this value owns.
        unsafe { FindCloseChangeNotification(self.change) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::mpsc, time::Duration};

    #[test]
    fn reports_changes_after_each_arming() {
        let dir = std::env::temp_dir().join(format!("rivulet-watch-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (seen, events) = mpsc::channel();
        let mut watch = DirWatch::new(&dir, move || seen.send(()).unwrap()).unwrap();
        assert!(events.recv_timeout(Duration::from_millis(100)).is_err());
        for _ in 0..2 {
            std::fs::write(dir.join("a"), "a").unwrap();
            events.recv_timeout(Duration::from_secs(5)).unwrap();
            // Whatever else that write reported.
            while watch.rearm().is_ok() && events.recv_timeout(Duration::from_millis(200)).is_ok() {
            }
        }
        drop(watch);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
