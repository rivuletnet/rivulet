//! The machine-wide measurement lock: one `flock` on a fixed file, so only
//! one measurement runs on a machine at a time (host and virtual machine
//! each have their own). The kernel drops the lock when the holder exits,
//! however it exits.

use rustix::fs::{FlockOperation, Mode, flock};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read as _, Seek as _, Write as _},
    os::unix::fs::OpenOptionsExt as _,
    path::PathBuf,
    time::{Duration, Instant},
};

/// Overrides the lock file (tests use their own).
pub const LOCK_ENV: &str = "RIVULET_RULER_LOCK";
/// The lock file. Not under `TMPDIR`: on macOS that is per user, and runs
/// as root and as a user must share one lock.
const DEFAULT_PATH: &str = "/tmp/rivulet-ruler.lock";
/// How often a waiting run says who holds the lock.
const REPORT_EVERY: Duration = Duration::from_secs(60);

/// The lock file in use.
pub fn path() -> PathBuf {
    std::env::var_os(LOCK_ENV).map_or_else(|| PathBuf::from(DEFAULT_PATH), PathBuf::from)
}

/// A held lock; released when dropped (or when the process ends).
#[derive(Debug)]
pub struct Lock {
    _file: File,
    /// The lock file.
    pub path: PathBuf,
    /// How long this run waited for it.
    pub waited: Duration,
    /// Who held it when this run started waiting, if anyone.
    pub waited_for: Option<String>,
}

/// Opens the lock file for writing if possible (so the holder can say who
/// it is), else for reading (enough for `flock`). Never with `O_CREAT` on an
/// existing file: Linux's `protected_regular` refuses that, even to root,
/// for another user's file in `/tmp`.
fn open(path: &PathBuf) -> io::Result<(File, bool)> {
    loop {
        match OpenOptions::new().read(true).write(true).open(path) {
            Ok(file) => return Ok((file, true)),
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
                return File::open(path).map(|f| (f, false));
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        match OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .mode(0o666)
            .open(path)
        {
            Ok(file) => {
                // Runs as root and as a user share the file whatever the umask.
                let _ = rustix::fs::fchmod(&file, Mode::from_raw_mode(0o666));
                return Ok((file, true));
            }
            // Another run created it in between: open that one.
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
}

fn holder(file: &mut File) -> String {
    let mut text = String::new();
    let _ = file.rewind();
    let _ = file.read_to_string(&mut text);
    let text = text.trim();
    if text.is_empty() {
        "another run (it did not say who)".into()
    } else {
        text.to_owned()
    }
}

/// Takes the lock for `what` (for example `run --suite direct`), waiting
/// as long as another run holds it and saying who that is.
pub fn acquire(what: &str) -> Result<Lock, String> {
    acquire_at(path(), what)
}

fn acquire_at(path: PathBuf, what: &str) -> Result<Lock, String> {
    if let Some(dir) = path.parent() {
        let _ = fs::create_dir_all(dir);
    }
    let (mut file, writable) =
        open(&path).map_err(|e| format!("open the lock {}: {e}", path.display()))?;
    let began = Instant::now();
    let mut waited_for = None;
    let mut reported: Option<Instant> = None;
    loop {
        match flock(&file, FlockOperation::NonBlockingLockExclusive) {
            Ok(()) => break,
            Err(e) if e == rustix::io::Errno::WOULDBLOCK || e == rustix::io::Errno::INTR => {
                let who = holder(&mut file);
                if reported.is_none_or(|at| at.elapsed() >= REPORT_EVERY)
                    || waited_for.as_ref() != Some(&who)
                {
                    eprintln!(
                        "waiting for the measurement lock ({}), held by: {who} ({:.0} s so far)",
                        path.display(),
                        began.elapsed().as_secs_f64()
                    );
                    reported = Some(Instant::now());
                }
                waited_for.get_or_insert(who);
                std::thread::sleep(Duration::from_millis(500));
            }
            Err(e) => return Err(format!("lock {}: {e}", path.display())),
        }
    }
    if writable {
        let args: Vec<String> = std::env::args().collect();
        let text = format!(
            "pid {} uid {} since {}: {what} ({})\n",
            std::process::id(),
            rustix::process::getuid().as_raw(),
            crate::util::rfc3339(std::time::SystemTime::now()),
            args.join(" ")
        );
        let _ = file.set_len(0);
        let _ = file.rewind();
        let _ = file.write_all(text.as_bytes());
        let _ = file.flush();
    }
    Ok(Lock {
        _file: file,
        path,
        waited: began.elapsed(),
        waited_for,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};

    /// Run as a child by `a_killed_holder_releases_the_lock`: takes the lock
    /// named by the environment, says so, then waits to be killed.
    #[test]
    fn lock_holder_child() {
        let Some(path) = std::env::var_os("RULER_TEST_HOLD") else {
            return;
        };
        let (file, _) = open(&PathBuf::from(path)).unwrap();
        flock(&file, FlockOperation::LockExclusive).unwrap();
        println!("locked");
        std::thread::sleep(Duration::from_secs(60));
    }

    #[test]
    fn a_killed_holder_releases_the_lock() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("lock");
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "guard::lock::tests::lock_holder_child",
                "--nocapture",
            ])
            .env("RULER_TEST_HOLD", &path)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut out = child.stdout.take().unwrap();
        let mut seen = String::new();
        let mut buf = [0u8; 256];
        while !seen.contains("locked") {
            let n = out.read(&mut buf).unwrap();
            assert!(n > 0, "the child ended before taking the lock: {seen}");
            seen.push_str(&String::from_utf8_lossy(&buf[..n]));
        }
        // Held by the child: not available.
        let (file, _) = open(&path).unwrap();
        assert!(flock(&file, FlockOperation::NonBlockingLockExclusive).is_err());
        // Killed (no chance to unlock): the kernel releases it.
        child.kill().unwrap();
        child.wait().unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while flock(&file, FlockOperation::NonBlockingLockExclusive).is_err() {
            assert!(Instant::now() < deadline, "the lock stayed held");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn acquire_waits_for_the_holder_and_records_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("lock");
        let (mut held, writable) = open(&path).unwrap();
        assert!(writable);
        flock(&held, FlockOperation::LockExclusive).unwrap();
        held.write_all(b"pid 1 holder\n").unwrap();
        let release = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(1200));
            drop(held);
        });
        let lock = acquire_at(path.clone(), "test").unwrap();
        release.join().unwrap();
        assert!(lock.waited >= Duration::from_secs(1), "{:?}", lock.waited);
        assert_eq!(lock.waited_for.as_deref(), Some("pid 1 holder"));
        // The new holder says who it is.
        let text = fs::read_to_string(&path).unwrap();
        assert!(
            text.starts_with(&format!("pid {} ", std::process::id())),
            "{text}"
        );
        assert!(text.contains(": test ("), "{text}");
        // Free again once dropped.
        drop(lock);
        let lock = acquire_at(path, "again").unwrap();
        assert!(lock.waited_for.is_none());
    }
}
