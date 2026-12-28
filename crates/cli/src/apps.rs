//! The apps a macOS service belongs to. Dragging an app to the Trash is how
//! people remove it, and the service would go on without one: no window, no
//! switch. So a service that an app installed keeps a list of that app and
//! those that connected to it since (`apps.json` in the state directory),
//! and the supervisor uninstalls it once none of them is there any more. One
//! installed from the command line has no list and stays, whoever uses it or
//! updates it; so does one from before there were lists.
//!
//! Only an app that is known to be gone counts: its folder is there and it
//! is not, or it is in a Trash. A volume that is not mounted and a folder
//! that cannot be read say nothing. An app that moved is followed through
//! an open descriptor.
use rustix::{
    buffer::spare_capacity,
    event::kqueue::{Event, EventFilter, EventFlags, VnodeEvents, kevent, kqueue},
    fs::{Mode, OFlags},
};
use std::{
    collections::BTreeMap,
    ffi::OsStr,
    io,
    os::{
        fd::{AsRawFd, OwnedFd},
        unix::ffi::OsStrExt,
    },
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::io::{Interest, unix::AsyncFd};
use tracing::{info, warn};

/// File in the state directory with the bundles' paths.
const FILE: &str = "apps.json";
/// How long every app has to be gone. Replacing one leaves a moment without
/// any. Who throws one away looks soon whether all of it went.
pub(crate) const GRACE: Duration = Duration::from_secs(15);

/// The app bundle the executable `exe` runs from, if it is one with a kernel
/// in it. An app that macOS runs from a hidden read-only copy, or that is
/// still on its disk image, is not where it is going to stay.
pub(crate) fn bundle(exe: &Path) -> Option<PathBuf> {
    let contents = exe.parent()?.parent()?;
    let app = contents.parent()?;
    let named = contents.file_name()? == "Contents"
        && app.extension()? == "app"
        && matches!(exe.parent()?.file_name()?.to_str()?, "MacOS" | "Helpers");
    let stays = !app.starts_with("/private/var/folders") && !read_only(app);
    (named && stays && app.join("Contents/Helpers/rivulet").is_file()).then(|| app.into())
}

/// Adds the apps among the `clients` of the control socket to the list.
pub(crate) async fn follow_clients(
    mut clients: tokio::sync::mpsc::UnboundedReceiver<i32>,
    state_dir: PathBuf,
) {
    while let Some(pid) = clients.recv().await {
        if let Some(app) = rivulet_engine::pid_path(pid)
            .ok()
            .as_deref()
            .and_then(bundle)
            && let Err(e) = connected(&state_dir, &app)
        {
            warn!("cannot remember the app {}: {e}", app.display());
        }
    }
}

fn read_only(path: &Path) -> bool {
    rustix::fs::statvfs(path)
        .is_ok_and(|s| s.f_flag.contains(rustix::fs::StatVfsMountFlags::RDONLY))
}

fn read(state_dir: &Path) -> Vec<PathBuf> {
    std::fs::read(state_dir.join(FILE))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

fn write(state_dir: &Path, apps: &[PathBuf]) -> io::Result<()> {
    let path = state_dir.join(FILE);
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec(apps)?)?;
    std::fs::File::open(&tmp)?.sync_all()?;
    std::fs::rename(&tmp, &path)
}

/// `exe` installs the service, over one already there if `replaces`: a new
/// one belongs to the app `exe` is in. An app that updates one without a list
/// does not make it its own.
pub(crate) fn installed(state_dir: &Path, exe: &Path, replaces: bool) -> io::Result<()> {
    belongs(state_dir, bundle(exe), replaces)
}

fn belongs(state_dir: &Path, app: Option<PathBuf>, replaces: bool) -> io::Result<()> {
    match app {
        Some(app) if !replaces || !read(state_dir).is_empty() => {
            std::fs::create_dir_all(state_dir)?;
            write(state_dir, &[app])
        }
        _ => forget(state_dir),
    }
}

/// The service is gone; one installed later is not this one.
pub(crate) fn forget(state_dir: &Path) -> io::Result<()> {
    match std::fs::remove_file(state_dir.join(FILE)) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// The service belongs to `app` too, if it is an app's.
fn connected(state_dir: &Path, app: &Path) -> io::Result<()> {
    let mut apps = read(state_dir);
    if apps.is_empty() || apps.iter().any(|a| a == app) {
        return Ok(());
    }
    // Those thrown away long ago are forgotten here.
    apps.retain(|a| place(a) != Place::Gone);
    apps.push(app.into());
    info!("the service belongs to {}", app.display());
    write(state_dir, &apps)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Place {
    There,
    Gone,
    /// Its volume or folder is not there, or cannot be read.
    Unknown,
}

fn in_trash(path: &Path) -> bool {
    path.components()
        .any(|c| matches!(c, Component::Normal(n) if n == ".Trash" || n == ".Trashes"))
}

fn place(app: &Path) -> Place {
    if in_trash(app) {
        return Place::Gone;
    }
    match std::fs::symlink_metadata(app) {
        Ok(_) => Place::There,
        Err(e) if e.kind() == io::ErrorKind::NotFound => match app.parent().map(Path::is_dir) {
            Some(true) => Place::Gone,
            _ => Place::Unknown,
        },
        Err(_) => Place::Unknown,
    }
}

/// The supervisor's watch over the apps.
pub(crate) struct Watch {
    state_dir: PathBuf,
    /// Where each app is open, to follow it when it moves.
    open: BTreeMap<PathBuf, OwnedFd>,
    gone_since: Option<Instant>,
    abandoned: bool,
    /// Tells when an app moves or goes; without it they are only looked at
    /// now and then.
    moves: Option<Arc<OwnedFd>>,
}

/// Returns once the apps of `watch` are gone for good.
pub(crate) async fn abandoned(watch: &Mutex<Watch>) {
    loop {
        let (moves, left) = {
            let mut watch = watch.lock().unwrap();
            let now = Instant::now();
            if watch.look(now) {
                return;
            }
            (watch.moves.clone(), watch.left(now))
        };
        let over = async {
            match left {
                Some(left) => tokio::time::sleep(left).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            () = over => {}
            () = moved(moves) => {}
        }
    }
}

/// Waits until the queue `moves` tells of an app.
#[allow(unsafe_code)]
async fn moved(moves: Option<Arc<OwnedFd>>) {
    // SAFETY: the queue stays open as long as something here holds it.
    let queue =
        moves.and_then(|q| unsafe { AsyncFd::register_with_interest(q, Interest::READABLE) }.ok());
    if let Some(queue) = &queue
        && queue.readable().await.is_ok()
        && take(queue.get_ref()).is_ok()
    {
        return;
    }
    std::future::pending().await
}

/// Has the queue tell when the app open at `app` moves or goes.
#[allow(unsafe_code)]
fn tell(queue: &OwnedFd, app: &OwnedFd) -> io::Result<()> {
    let event = Event::new(
        EventFilter::Vnode {
            vnode: app.as_raw_fd(),
            flags: VnodeEvents::RENAME | VnodeEvents::DELETE,
        },
        EventFlags::ADD | EventFlags::CLEAR,
        std::ptr::null_mut(),
    );
    // SAFETY: `app` is open, and the kernel drops the event when it is closed.
    unsafe {
        kevent(
            queue,
            &[event],
            &mut [] as &mut [Event; 0],
            Some(Duration::ZERO),
        )
    }?;
    Ok(())
}

/// Takes what the queue tells.
#[allow(unsafe_code)]
fn take(queue: &OwnedFd) -> io::Result<()> {
    let mut events = Vec::with_capacity(8);
    // SAFETY: nothing is added to the queue.
    unsafe {
        kevent(
            queue,
            &[],
            spare_capacity(&mut events),
            Some(Duration::ZERO),
        )
    }?;
    Ok(())
}

impl Watch {
    pub fn new(state_dir: &Path) -> Self {
        Self {
            state_dir: state_dir.into(),
            open: BTreeMap::new(),
            gone_since: None,
            abandoned: false,
            moves: kqueue().ok().map(Arc::new),
        }
    }

    /// How long the apps, all gone, still have at `now`.
    fn left(&self, now: Instant) -> Option<Duration> {
        self.gone_since
            .map(|since| GRACE.saturating_sub(now.saturating_duration_since(since)))
    }

    /// What the last look said.
    pub fn is_abandoned(&self) -> bool {
        self.abandoned
    }

    /// Looks at the apps at `now`; whether all have been gone for [`GRACE`].
    /// Never so for a service no app is known of.
    pub fn look(&mut self, now: Instant) -> bool {
        let known = read(&self.state_dir);
        let apps: Vec<PathBuf> = known.iter().map(|app| self.follow(app)).collect();
        if apps != known {
            let _ = write(&self.state_dir, &apps);
        }
        self.open.retain(|app, _| apps.contains(app));
        if apps.is_empty() || apps.iter().any(|app| place(app) != Place::Gone) {
            self.gone_since = None;
        } else {
            let since = *self.gone_since.get_or_insert(now);
            self.abandoned = now.saturating_duration_since(since) >= GRACE;
        }
        self.abandoned
    }

    /// Where `app` is now.
    fn follow(&mut self, app: &Path) -> PathBuf {
        match place(app) {
            Place::There => {
                if !self.open.contains_key(app)
                    && let Ok(fd) = rustix::fs::open(
                        app,
                        OFlags::from_bits_retain(libc::O_EVTONLY.cast_unsigned())
                            | OFlags::DIRECTORY
                            | OFlags::CLOEXEC,
                        Mode::empty(),
                    )
                {
                    if let Some(moves) = &self.moves {
                        let _ = tell(moves, &fd);
                    }
                    self.open.insert(app.into(), fd);
                }
            }
            Place::Gone => {
                if let Some(fd) = self.open.remove(app)
                    && let Ok(path) = rustix::fs::getpath(&fd)
                {
                    let moved = PathBuf::from(OsStr::from_bytes(path.to_bytes()));
                    if place(&moved) == Place::There {
                        self.open.insert(moved.clone(), fd);
                        return moved;
                    }
                }
            }
            Place::Unknown => {}
        }
        app.into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(dir: &Path, name: &str) -> PathBuf {
        let app = dir.join(name);
        std::fs::create_dir_all(app.join("Contents/Helpers")).unwrap();
        std::fs::write(app.join("Contents/Helpers/rivulet"), "").unwrap();
        app
    }

    struct Setup {
        dir: tempfile::TempDir,
        watch: Watch,
        start: Instant,
    }
    impl Setup {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            // The temporary directory is a link; the kernel gives resolved paths.
            let watch = Watch::new(dir.path());
            Self {
                dir,
                watch,
                start: Instant::now(),
            }
        }
        fn path(&self) -> PathBuf {
            self.dir.path().canonicalize().unwrap()
        }
        /// The service was installed by `app`.
        fn installed_by(&self, app: &Path) {
            belongs(self.dir.path(), Some(app.into()), false).unwrap();
        }
        fn at(&mut self, seconds: u64) -> bool {
            self.watch.look(self.start + Duration::from_secs(seconds))
        }
    }

    #[test]
    fn a_service_from_the_command_line_outlives_the_apps_that_used_it() {
        let mut s = Setup::new();
        let a = app(&s.path(), "A.app");
        // Also one an app installed before.
        s.installed_by(&a);
        installed(s.dir.path(), Path::new("/opt/homebrew/bin/rivulet"), true).unwrap();
        connected(s.dir.path(), &a).unwrap();
        belongs(s.dir.path(), Some(a.clone()), true).unwrap();
        assert!(!s.dir.path().join(FILE).exists());
        std::fs::remove_dir_all(&a).unwrap();
        assert!(!s.at(0));
        assert!(!s.at(3600));
    }

    #[test]
    fn an_app_that_installs_its_service_again_keeps_it() {
        let mut s = Setup::new();
        let a = app(&s.path(), "A.app");
        s.installed_by(&a);
        belongs(s.dir.path(), Some(a.clone()), true).unwrap();
        std::fs::remove_dir_all(&a).unwrap();
        assert!(!s.at(0));
        assert!(s.at(15));
    }

    #[test]
    fn a_deleted_app_abandons_the_service_after_a_while() {
        let mut s = Setup::new();
        let a = app(&s.path(), "A.app");
        s.installed_by(&a);
        assert!(!s.at(0));
        std::fs::remove_dir_all(&a).unwrap();
        assert!(!s.at(20));
        assert!(!s.at(34));
        assert!(s.at(35));
    }

    #[test]
    fn a_replaced_app_starts_the_wait_anew() {
        let mut s = Setup::new();
        let a = app(&s.path(), "A.app");
        s.installed_by(&a);
        std::fs::remove_dir_all(&a).unwrap();
        assert!(!s.at(0));
        app(&s.path(), "A.app");
        assert!(!s.at(14));
        std::fs::remove_dir_all(&a).unwrap();
        assert!(!s.at(20));
        assert!(!s.at(34));
        assert!(s.at(35));
    }

    #[test]
    fn a_moved_app_is_followed_but_not_into_the_trash() {
        let mut s = Setup::new();
        let a = app(&s.path(), "A.app");
        s.installed_by(&a);
        assert!(!s.at(0));
        let b = s.path().join("Other/B.app");
        std::fs::create_dir(b.parent().unwrap()).unwrap();
        std::fs::rename(&a, &b).unwrap();
        assert!(!s.at(20));
        assert_eq!(read(s.dir.path()), std::slice::from_ref(&b));
        std::fs::create_dir(s.path().join(".Trash")).unwrap();
        std::fs::rename(&b, s.path().join(".Trash/B.app")).unwrap();
        assert!(!s.at(40));
        assert!(s.at(55));
    }

    #[test]
    fn one_app_left_is_enough() {
        let mut s = Setup::new();
        let a = app(&s.path(), "A.app");
        let b = app(&s.path(), "B.app");
        s.installed_by(&a);
        connected(s.dir.path(), &b).unwrap();
        std::fs::remove_dir_all(&a).unwrap();
        assert!(!s.at(0));
        assert!(!s.at(600));
        std::fs::remove_dir_all(&b).unwrap();
        assert!(!s.at(700));
        assert!(s.at(715));
    }

    #[tokio::test]
    async fn an_app_thrown_away_is_missed_at_once() {
        let s = Setup::new();
        let a = app(&s.path(), "A.app");
        s.installed_by(&a);
        std::fs::create_dir(s.path().join(".Trash")).unwrap();
        let watch = Mutex::new(s.watch);
        let away = async {
            tokio::time::sleep(Duration::from_millis(50)).await;
            std::fs::rename(&a, s.dir.path().join(".Trash/A.app")).unwrap();
            while watch.lock().unwrap().gone_since.is_none() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        tokio::select! {
            () = away => {}
            () = abandoned(&watch) => panic!("not at once"),
            () = tokio::time::sleep(Duration::from_secs(5)) => panic!("not noticed"),
        }
    }

    #[test]
    fn an_absent_volume_says_nothing() {
        let mut s = Setup::new();
        let a = s.path().join("Volume/A.app");
        s.installed_by(&a);
        assert!(!s.at(0));
        assert!(!s.at(3600));
    }

    #[test]
    fn only_an_app_with_a_kernel_counts() {
        let s = Setup::new();
        let a = app(&s.path(), "A.app");
        assert!(!read_only(&a));
        for exe in ["Contents/MacOS/Rivulet", "Contents/Helpers/rivulet"] {
            // The test's own directory is under /var/folders.
            let hidden = a.starts_with("/private/var/folders");
            assert_eq!(bundle(&a.join(exe)), (!hidden).then(|| a.clone()));
        }
        assert_eq!(
            bundle(Path::new("/usr/local/libexec/rivulet/rivulet")),
            None
        );
        std::fs::remove_file(a.join("Contents/Helpers/rivulet")).unwrap();
        assert_eq!(bundle(&a.join("Contents/MacOS/Rivulet")), None);
    }
}
