//! Windows: change notifications on the directories. Nothing reports the
//! wall clock being set to a process without a window, so that is left to
//! looking periodically.
use rivulet_windows::watch::DirWatch;
use std::{
    collections::BTreeSet,
    io,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use tokio::sync::Notify;

#[derive(Default)]
pub(super) struct Files {
    seen: Arc<Notify>,
    dirs: Vec<Dir>,
}

struct Dir {
    watch: DirWatch,
    fired: Arc<AtomicBool>,
}

impl Files {
    pub fn new() -> io::Result<Self> {
        Ok(Self::default())
    }

    /// A directory watch also reports what happens to the files in it, so
    /// only the directories are watched. All of them anew: one may have been
    /// replaced.
    pub fn watch(
        &mut self,
        _files: &BTreeSet<PathBuf>,
        dirs: &BTreeSet<PathBuf>,
    ) -> io::Result<()> {
        let mut watches = Vec::with_capacity(dirs.len());
        for dir in dirs {
            let fired = Arc::new(AtomicBool::new(false));
            let (seen, flag) = (self.seen.clone(), fired.clone());
            let watch = DirWatch::new(dir, move || {
                flag.store(true, Ordering::Release);
                seen.notify_one();
            });
            match watch {
                Ok(watch) => watches.push(Dir { watch, fired }),
                // Not there yet: its parent would have to be followed; the
                // next configuration change looks again.
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                    ) => {}
                Err(e) => return Err(e),
            }
        }
        self.dirs = watches;
        Ok(())
    }

    pub async fn changed(&mut self) -> io::Result<()> {
        self.seen.notified().await;
        // A directory that is gone cannot be watched again until
        // [`Files::watch`] finds it.
        self.dirs.retain_mut(|dir| {
            !dir.fired.swap(false, Ordering::AcqRel) || dir.watch.rearm().is_ok()
        });
        Ok(())
    }
}

pub(super) enum Clock {}

impl Clock {
    pub fn new() -> io::Result<Self> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Windows does not report it",
        ))
    }
    pub async fn changed(&mut self) -> io::Result<()> {
        match *self {}
    }
}
