//! The change journal: system changes that do not undo themselves when the
//! process exits are written down, with how to undo them, before they are
//! made.
//!
//! The journal is a small JSON file in the state directory, rewritten
//! atomically (temporary file, `fsync`, rename, `fsync` of the directory) on
//! every change. A [`Journal`] holds an exclusive lock (`flock`, or
//! `LockFileEx` on Windows) on a lock file next
//! to it for as long as it lives, so a second instance using the same state
//! directory, or [`cleanup`] run while Rivulet is running, fails instead of
//! undoing changes that are still in use. The lock goes away with the
//! process, including on `kill -9`.
//!
//! Reverting is idempotent: undoing a change that is already gone succeeds,
//! and only entries carrying Rivulet's marker are ever removed from the
//! system (see each [`Change`] variant).
use crate::error::Error;
#[cfg(unix)]
use rivulet_core::fd::OwnedFd;
#[cfg(windows)]
use rivulet_windows::fs::OpenOptionsExt;
use serde::{Deserialize, Serialize};
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::{
    fmt,
    fs::{self, File, OpenOptions, TryLockError},
    io::{self, Write},
    net::IpAddr,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};

const JOURNAL_FILE: &str = "tun-journal.json";
const LOCK_FILE: &str = "tun-journal.lock";
const FORMAT_VERSION: u32 = 1;

/// The change journal of one Rivulet instance.
///
/// Cloning is cheap and shares the same journal and lock.
#[derive(Clone)]
pub struct Journal {
    inner: Arc<Mutex<Inner>>,
}

struct Inner {
    path: PathBuf,
    /// Holds the `flock`; never read.
    _lock: File,
    entries: Vec<Entry>,
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    next_id: u64,
}

impl fmt::Debug for Journal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let inner = self.lock();
        f.debug_struct("Journal")
            .field("path", &inner.path)
            .field("entries", &inner.entries.len())
            .finish()
    }
}

/// Identifies a journal entry.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct EntryId(u64);

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Entry {
    id: EntryId,
    change: Change,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct JournalFile {
    version: u32,
    entries: Vec<Entry>,
}

/// A system change that does not undo itself when the process exits.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum Change {
    /// A Linux policy routing rule. Rivulet's rules carry
    /// [`RIVULET_PROTOCOL`](crate::journal::RIVULET_PROTOCOL) as their protocol,
    /// and deleting one matches on it, so a rule someone else added is never
    /// removed.
    IpRule(RuleSpec),
    /// A rewritten `resolv.conf`. It is restored only while the file still
    /// starts with Rivulet's marker line; if anything else rewrote it since,
    /// it is left alone.
    ResolvConf {
        /// The file that was rewritten.
        path: PathBuf,
        /// What was there before.
        original: FileBackup,
    },
    /// A macOS interface-scoped default route (see
    /// [`EgressRoutes`](crate::EgressRoutes)). Only a route carrying
    /// Rivulet's marker flag is deleted.
    ScopedDefault {
        /// IPv6 rather than IPv4.
        v6: bool,
        /// The interface's name; its index changes if it is recreated.
        interface: String,
    },
    /// Before and after proxy settings of the macOS network services, or the Windows user,
    /// we changed them for.
    SystemProxy {
        services: Vec<crate::system_proxy::ProxyBackup>,
    },
    /// Destination prefixes and pf settings owned by macOS strict routing.
    MacStrict(MacStrictState),
    /// A macOS host route with an MTU of 1280, scoped to the egress
    /// interface (see [`MtuRoutes`](crate::MtuRoutes)). Only a route
    /// carrying Rivulet's marker flag is deleted.
    MtuRoute {
        /// The destination.
        destination: IpAddr,
        /// The interface's name; its index changes if it is recreated.
        interface: String,
    },
    /// Default NetBIOS registration disabled on our own Wintun adapter.
    /// A killed process can leave the device's registry key behind.
    #[cfg(windows)]
    WintunNetbios { interface: String },
    /// A rule of the Windows firewall (see [`OpenPort`](crate::OpenPort)). No
    /// other rule has its name.
    FirewallRule {
        /// What the rule is called.
        name: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct MacStrictState {
    pub(crate) routes: Vec<ipnet::IpNet>,
    pub(crate) label: String,
    pub(crate) reference: PfReference,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "stage", rename_all = "snake_case")]
pub(crate) enum PfReference {
    None,
    Pending,
    Held { token: u64, pid: u32 },
}

/// Routing protocol (`FRA_PROTOCOL` of rules, `rtm_protocol` of routes) that marks what Rivulet adds on Linux.
///
/// Values 0 to 4 belong to the kernel and the values listed in iproute2's
/// `rt_protos` to known daemons; 114 (`'r'`) is none of them.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) const RIVULET_PROTOCOL: u8 = 114;

/// A Linux policy routing rule as Rivulet adds it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct RuleSpec {
    /// 4 or 6.
    pub(crate) family: u8,
    pub(crate) priority: u32,
    pub(crate) action: RuleAction,
    /// Matches packets whose mark is *not* this value.
    pub(crate) unless_mark: Option<u32>,
}

/// What a rule does with matching packets.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum RuleAction {
    Unreachable,
}

/// The state of a file before Rivulet replaced it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(crate) enum FileBackup {
    /// The file did not exist.
    Missing,
    /// The path was a symbolic link.
    Symlink {
        /// Where it pointed.
        target: PathBuf,
    },
    /// A regular file.
    File {
        /// Its contents.
        contents: Vec<u8>,
        /// Its permission bits.
        mode: u32,
    },
}

impl fmt::Display for Change {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::IpRule(rule) => {
                write!(f, "IPv{} rule at priority {}: ", rule.family, rule.priority)?;
                if let Some(mark) = rule.unless_mark {
                    write!(f, "not fwmark {mark:#x} ")?;
                }
                match rule.action {
                    RuleAction::Unreachable => write!(f, "unreachable"),
                }
            }
            Self::ResolvConf { path, .. } => write!(f, "rewritten {}", path.display()),
            Self::SystemProxy { .. } => f.write_str("system proxy settings"),
            Self::MacStrict(_) => f.write_str("macOS strict_route routes and pf anchor"),
            Self::ScopedDefault { v6, interface } => write!(
                f,
                "IPv{} default route scoped to {interface}",
                if *v6 { 6 } else { 4 }
            ),
            Self::MtuRoute {
                destination,
                interface,
            } => write!(
                f,
                "route to {destination} with MTU 1280 scoped to {interface}"
            ),
            #[cfg(windows)]
            Self::WintunNetbios { interface } => {
                write!(f, "NetBIOS on Wintun adapter {interface:?}")
            }
            Self::FirewallRule { name } => write!(f, "firewall rule {name:?}"),
        }
    }
}

/// What a cleanup reverted, and what it could not.
#[derive(Debug, Default)]
#[non_exhaustive]
pub struct CleanupReport {
    /// Changes that were undone (or found already gone), described.
    pub reverted: Vec<String>,
    /// Changes that could not be undone. They stay in the journal, so the
    /// next cleanup tries again.
    pub failed: Vec<CleanupFailure>,
    /// Warnings about side effects that might remain after recovery.
    pub warnings: Vec<String>,
    /// Among them: a pf enable reference may remain until the machine
    /// restarts.
    pub pf_reference_kept: bool,
}

impl CleanupReport {
    /// Whether nothing failed.
    pub fn is_clean(&self) -> bool {
        self.failed.is_empty()
    }
}

/// A change that a cleanup could not undo.
#[derive(Debug)]
#[non_exhaustive]
pub struct CleanupFailure {
    /// The change, described.
    pub change: String,
    /// Why undoing it failed.
    pub error: io::Error,
    /// Nothing is wrong: it belongs to a user who is not logged in, and a
    /// running kernel undoes it when the user is.
    pub user_away: bool,
}

/// Undoes journaled changes; the platform implementation is
/// [`crate::sys::revert`].
pub(crate) trait Revert {
    /// Undoes `change`. Must succeed if the change is already gone.
    fn revert(&mut self, change: &Change) -> io::Result<()>;
}

struct SystemRevert;

impl Revert for SystemRevert {
    fn revert(&mut self, change: &Change) -> io::Result<()> {
        crate::sys::revert(change)
    }
}

/// Reverts every change journaled in `state_dir` by a previous run.
///
/// This is what `rivulet cleanup` does. It is idempotent, and a missing state
/// directory or journal means there is nothing to do. It fails with
/// [`Error::JournalInUse`] while a running instance holds the journal.
/// Changes that cannot be undone are reported in
/// [`CleanupReport::failed`] and kept for the next attempt.
pub fn cleanup(state_dir: &Path) -> Result<CleanupReport, Error> {
    cleanup_with(state_dir, &mut SystemRevert)
}

pub(crate) fn cleanup_with(
    state_dir: &Path,
    revert: &mut impl Revert,
) -> Result<CleanupReport, Error> {
    if !state_dir.join(JOURNAL_FILE).exists() {
        return Ok(CleanupReport::default());
    }
    let (_journal, report) = Journal::open_with(state_dir, revert)?;
    Ok(report)
}

/// How long a lock that looks held is tried again before the journal counts
/// as in use. A process spawned by any thread holds a copy of every open
/// descriptor until it executes, close-on-exec or not, and an `flock` lasts
/// until the last copy closes: a journal dropped and opened again in the
/// same process can find its lock held for that moment.
const LOCK_PATIENCE: Duration = Duration::from_millis(200);

/// Takes the journal's lock, or fails with [`Error::JournalInUse`] when it
/// stays held for [`LOCK_PATIENCE`].
fn lock_briefly(lock: &File, state_dir: &Path) -> Result<(), Error> {
    let deadline = Instant::now() + LOCK_PATIENCE;
    loop {
        match lock.try_lock() {
            Ok(()) => return Ok(()),
            Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(2));
            }
            Err(TryLockError::WouldBlock) => {
                return Err(Error::JournalInUse(state_dir.join(JOURNAL_FILE)));
            }
            Err(TryLockError::Error(err)) => return Err(Error::sys("lock the journal", err)),
        }
    }
}

pub(crate) fn lock_file(state_dir: &Path) -> Result<File, Error> {
    let lock_path = state_dir.join(LOCK_FILE);
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(&lock_path)
        .map_err(Error::at("open the journal lock"))?;
    lock_briefly(&lock, state_dir)?;
    Ok(lock)
}

impl Journal {
    /// Opens the journal in `state_dir` (created with mode 0700 if missing)
    /// and reverts whatever a previous run left in it.
    ///
    /// The returned journal holds the lock until the last clone is dropped.
    /// Fails with [`Error::JournalInUse`] if another instance holds it.
    pub fn open(state_dir: &Path) -> Result<(Self, CleanupReport), Error> {
        Self::open_with(state_dir, &mut SystemRevert)
    }

    pub(crate) fn open_with(
        state_dir: &Path,
        revert: &mut impl Revert,
    ) -> Result<(Self, CleanupReport), Error> {
        create_state_dir(state_dir).map_err(Error::at("create the state directory"))?;
        #[cfg(unix)]
        let lock = lock_file(state_dir)?;
        #[cfg(windows)]
        let lock = match crate::sys::owner::acquire(crate::LeaseRequest::Journal { adopt: false })
            .map_err(Error::at("ask the supervisor to lock the journal"))?
        {
            Some(pipe) => pipe,
            None => lock_file(state_dir)?,
        };
        let path = state_dir.join(JOURNAL_FILE);
        let entries = read(&path)?;
        let next_id = entries.iter().map(|e| e.id.0 + 1).max().unwrap_or(1);
        let journal = Self {
            inner: Arc::new(Mutex::new(Inner {
                path,
                _lock: lock,
                entries: Vec::new(),
                next_id,
            })),
        };

        let mut report = CleanupReport::default();
        let mut kept = Vec::new();
        // Undo in reverse order of recording.
        for entry in entries.into_iter().rev() {
            match revert.revert(&entry.change) {
                Ok(()) => {
                    if matches!(
                        entry.change,
                        Change::MacStrict(MacStrictState {
                            reference: PfReference::Pending,
                            ..
                        })
                    ) {
                        report.pf_reference_kept = true;
                        report.warnings.push(
                            "a pf enable reference may remain until the machine reboots".into(),
                        );
                    }
                    report.reverted.push(entry.change.to_string());
                }
                Err(error) => {
                    report.failed.push(CleanupFailure {
                        change: entry.change.to_string(),
                        user_away: error
                            .get_ref()
                            .and_then(|e| e.downcast_ref())
                            .is_some_and(|e| matches!(e, Error::UserAway(_))),
                        error,
                    });
                    kept.push(entry);
                }
            }
        }
        kept.reverse();
        {
            let mut inner = journal.lock();
            inner.entries = kept;
            inner.save()?;
        }
        Ok((journal, report))
    }

    /// A duplicate of the descriptor that holds the lock, for a new
    /// process taking the journal over ([`Journal::adopt`]): the lock
    /// belongs to the open file, so it stays held while either process
    /// keeps a descriptor. The caller stops recording changes once the new
    /// process has taken over.
    #[cfg(unix)]
    pub fn hand_over(&self) -> io::Result<OwnedFd> {
        self.lock()._lock.try_clone().map(Into::into)
    }

    /// Takes over the journal in `state_dir` that another process holds,
    /// with the descriptor of its lock from [`Journal::hand_over`]. Reverts
    /// nothing: the changes recorded are in use. Fails unless the
    /// descriptor is that journal's lock and holds it.
    #[cfg(unix)]
    pub fn adopt(state_dir: &Path, lock: OwnedFd) -> Result<Self, Error> {
        use std::os::unix::fs::MetadataExt;
        let lock = File::from(lock);
        let lock_path = state_dir.join(LOCK_FILE);
        let ours = fs::metadata(&lock_path).map_err(Error::at("read the journal lock"))?;
        let given = lock
            .metadata()
            .map_err(Error::at("read the journal lock"))?;
        if (ours.dev(), ours.ino()) != (given.dev(), given.ino()) {
            return Err(Error::Io {
                operation: "take over the journal",
                source: io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("the descriptor is not {}", lock_path.display()),
                ),
            });
        }
        // Succeeds when this open file holds the lock already; fails if
        // someone else holds it.
        lock_briefly(&lock, state_dir)?;
        let path = state_dir.join(JOURNAL_FILE);
        let entries = read(&path)?;
        let next_id = entries.iter().map(|e| e.id.0 + 1).max().unwrap_or(1);
        Ok(Self {
            inner: Arc::new(Mutex::new(Inner {
                path,
                _lock: lock,
                entries,
                next_id,
            })),
        })
    }

    /// Opens another lease on the lock held by this service's supervisor.
    #[cfg(windows)]
    pub fn adopt(state_dir: &Path) -> Result<Self, Error> {
        let lock = crate::sys::owner::acquire(crate::LeaseRequest::Journal { adopt: true })
            .map_err(Error::at("retain the journal lock"))?
            .ok_or(Error::Unsupported(
                "taking over a journal without a supervisor",
            ))?;
        let path = state_dir.join(JOURNAL_FILE);
        let entries = read(&path)?;
        let next_id = entries.iter().map(|e| e.id.0 + 1).max().unwrap_or(1);
        Ok(Self {
            inner: Arc::new(Mutex::new(Inner {
                path,
                _lock: lock,
                entries,
                next_id,
            })),
        })
    }

    /// Reads the entries again, for a journal adopted while the process
    /// that handed it over could still record changes.
    pub fn reload(&self) -> Result<(), Error> {
        let mut inner = self.lock();
        let entries = read(&inner.path)?;
        let next = entries.iter().map(|e| e.id.0 + 1).max().unwrap_or(1);
        inner.next_id = inner.next_id.max(next);
        inner.entries = entries;
        Ok(())
    }

    /// Path of the journal file.
    pub fn path(&self) -> PathBuf {
        self.lock().path.clone()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Writes `change` down durably. Call before making the change.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub(crate) fn record(&self, change: Change) -> Result<EntryId, Error> {
        let mut inner = self.lock();
        let id = EntryId(inner.next_id);
        inner.next_id += 1;
        inner.entries.push(Entry { id, change });
        if let Err(err) = inner.save() {
            inner.entries.pop();
            return Err(err);
        }
        Ok(id)
    }

    /// Removes an entry once its change is undone, or was never made.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub(crate) fn forget(&self, id: EntryId) -> Result<(), Error> {
        let mut inner = self.lock();
        let Some(at) = inner.entries.iter().position(|e| e.id == id) else {
            return Ok(());
        };
        let entry = inner.entries.remove(at);
        if let Err(err) = inner.save() {
            inner.entries.insert(at, entry);
            return Err(err);
        }
        Ok(())
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn replace(&self, id: EntryId, change: Change) -> Result<(), Error> {
        let mut inner = self.lock();
        let at = inner
            .entries
            .iter()
            .position(|entry| entry.id == id)
            .ok_or_else(|| Error::Conflict("the system change journal entry is missing".into()))?;
        let previous = std::mem::replace(&mut inner.entries[at].change, change);
        if let Err(err) = inner.save() {
            inner.entries[at].change = previous;
            return Err(err);
        }
        Ok(())
    }

    #[cfg(any(target_os = "macos", windows))]
    pub(crate) fn proxy_changes(&self) -> Vec<(EntryId, Vec<crate::system_proxy::ProxyBackup>)> {
        self.lock()
            .entries
            .iter()
            .filter_map(|entry| match &entry.change {
                Change::SystemProxy { services } => Some((entry.id, services.clone())),
                _ => None,
            })
            .collect()
    }

    #[cfg(test)]
    fn changes(&self) -> Vec<Change> {
        self.lock()
            .entries
            .iter()
            .map(|e| e.change.clone())
            .collect()
    }
}

/// Creates the state directory, for its owner only.
fn create_state_dir(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    return fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir);
    #[cfg(windows)]
    rivulet_windows::fs::create_private_dir(dir)
}

impl Inner {
    /// Persists the entries, or removes the file when there are none.
    fn save(&self) -> Result<(), Error> {
        let dir = self.path.parent().expect("journal is inside a directory");
        if self.entries.is_empty() {
            match fs::remove_file(&self.path) {
                Ok(()) => sync_dir(dir)?,
                Err(err) if err.kind() == io::ErrorKind::NotFound => {}
                Err(err) => return Err(Error::sys("remove the journal", err)),
            }
            return Ok(());
        }
        let file = JournalFile {
            version: FORMAT_VERSION,
            entries: self.entries.clone(),
        };
        let mut bytes = serde_json::to_vec_pretty(&file).expect("serializable");
        bytes.push(b'\n');
        let tmp = self.path.with_extension("json.tmp");
        let write = || -> io::Result<()> {
            let mut out = OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .mode(0o600)
                .open(&tmp)?;
            out.write_all(&bytes)?;
            out.sync_all()?;
            fs::rename(&tmp, &self.path)
        };
        write().map_err(Error::at("write the journal"))?;
        sync_dir(dir)
    }
}

fn sync_dir(dir: &Path) -> Result<(), Error> {
    rivulet_core::fs::sync_dir(dir).map_err(Error::at("sync the state directory"))
}

fn read(path: &Path) -> Result<Vec<Entry>, Error> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(Error::sys("read the journal", err)),
    };
    if bytes.iter().all(u8::is_ascii_whitespace) {
        return Ok(Vec::new());
    }
    let file: JournalFile = serde_json::from_slice(&bytes).map_err(|err| Error::Io {
        operation: "parse the journal",
        source: io::Error::new(io::ErrorKind::InvalidData, err),
    })?;
    if file.version != FORMAT_VERSION {
        return Err(Error::Io {
            operation: "parse the journal",
            source: io::Error::new(
                io::ErrorKind::InvalidData,
                format!("unknown journal version {}", file.version),
            ),
        });
    }
    Ok(file.entries)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Fake {
        reverted: Vec<Change>,
        fail: Vec<Change>,
        away: Vec<Change>,
    }

    impl Revert for Fake {
        fn revert(&mut self, change: &Change) -> io::Result<()> {
            if self.fail.contains(change) {
                return Err(io::Error::other("refused"));
            }
            if self.away.contains(change) {
                return Err(io::Error::other(Error::UserAway("undo it")));
            }
            self.reverted.push(change.clone());
            Ok(())
        }
    }

    fn rule(priority: u32) -> Change {
        Change::IpRule(RuleSpec {
            family: 6,
            priority,
            action: RuleAction::Unreachable,
            unless_mark: Some(0x5256),
        })
    }

    fn resolv() -> Change {
        Change::ResolvConf {
            path: "/etc/resolv.conf".into(),
            original: FileBackup::File {
                contents: b"nameserver 192.0.2.1\n".to_vec(),
                mode: 0o644,
            },
        }
    }

    #[test]
    fn record_forget_and_file_lifecycle() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state");
        let (journal, report) = Journal::open_with(&state, &mut Fake::default()).unwrap();
        assert!(report.is_clean() && report.reverted.is_empty());
        let path = journal.path();
        assert!(!path.exists());

        let a = journal.record(rule(9000)).unwrap();
        let b = journal.record(resolv()).unwrap();
        assert!(path.exists());
        let text = fs::read_to_string(&path).unwrap();
        assert!(
            text.contains("\"ip_rule\"") && text.contains("resolv_conf"),
            "{text}"
        );
        journal.forget(a).unwrap();
        assert_eq!(journal.changes(), [resolv()]);
        journal.forget(a).unwrap();
        journal.forget(b).unwrap();
        assert!(!path.exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&state).unwrap().permissions().mode() & 0o777,
                0o700
            );
        }
    }

    #[test]
    fn what_waits_for_a_user_is_told_apart_and_kept() {
        let dir = tempfile::tempdir().unwrap();
        {
            let (journal, _) = Journal::open_with(dir.path(), &mut Fake::default()).unwrap();
            journal.record(rule(9000)).unwrap();
            journal.record(rule(9001)).unwrap();
        }
        let mut fake = Fake {
            fail: vec![rule(9000)],
            away: vec![rule(9001)],
            ..Fake::default()
        };
        let (journal, report) = Journal::open_with(dir.path(), &mut fake).unwrap();
        let away: Vec<_> = report.failed.iter().map(|f| f.user_away).collect();
        assert_eq!(away, [true, false]);
        assert_eq!(journal.changes(), [rule(9000), rule(9001)]);
    }

    #[test]
    fn leftovers_are_reverted_in_reverse_order() {
        let dir = tempfile::tempdir().unwrap();
        {
            let (journal, _) = Journal::open_with(dir.path(), &mut Fake::default()).unwrap();
            journal.record(rule(9000)).unwrap();
            journal.record(rule(9001)).unwrap();
            journal.record(resolv()).unwrap();
            // Dropped without forgetting: what a crash leaves.
        }
        let mut fake = Fake::default();
        let report = cleanup_with(dir.path(), &mut fake).unwrap();
        assert!(report.is_clean());
        assert_eq!(fake.reverted, [resolv(), rule(9001), rule(9000)]);
        assert_eq!(report.reverted.len(), 3);
        assert!(!dir.path().join(JOURNAL_FILE).exists());
        // Idempotent: nothing left to do.
        let mut again = Fake::default();
        let report = cleanup_with(dir.path(), &mut again).unwrap();
        assert!(report.reverted.is_empty() && again.reverted.is_empty());
    }

    #[test]
    fn failures_stay_for_the_next_cleanup() {
        let dir = tempfile::tempdir().unwrap();
        {
            let (journal, _) = Journal::open_with(dir.path(), &mut Fake::default()).unwrap();
            journal.record(rule(9000)).unwrap();
            journal.record(resolv()).unwrap();
        }
        let mut fake = Fake {
            fail: vec![rule(9000)],
            ..Fake::default()
        };
        let report = cleanup_with(dir.path(), &mut fake).unwrap();
        assert!(!report.is_clean());
        assert_eq!(report.failed.len(), 1);
        assert!(report.failed[0].change.contains("priority 9000"));
        assert_eq!(fake.reverted, [resolv()]);

        let mut fake = Fake::default();
        let (journal, report) = Journal::open_with(dir.path(), &mut fake).unwrap();
        assert!(report.is_clean());
        assert_eq!(fake.reverted, [rule(9000)]);
        // Ids keep growing past the leftovers.
        let id = journal.record(resolv()).unwrap();
        assert!(id.0 >= 2, "{id:?}");
    }

    #[test]
    fn a_held_journal_cannot_be_opened_or_cleaned() {
        let dir = tempfile::tempdir().unwrap();
        let (journal, _) = Journal::open_with(dir.path(), &mut Fake::default()).unwrap();
        journal.record(rule(9000)).unwrap();
        let err = Journal::open_with(dir.path(), &mut Fake::default()).unwrap_err();
        assert!(matches!(err, Error::JournalInUse(_)), "{err}");
        let mut fake = Fake::default();
        let err = cleanup_with(dir.path(), &mut fake).unwrap_err();
        assert!(matches!(err, Error::JournalInUse(_)), "{err}");
        assert!(fake.reverted.is_empty());
        drop(journal);
        let report = cleanup_with(dir.path(), &mut fake).unwrap();
        assert_eq!(report.reverted.len(), 1);
    }

    /// Processes spawned meanwhile by other threads hold the lock for a
    /// moment after the journal is dropped; opening it again waits that out.
    #[test]
    fn spawned_processes_do_not_make_a_dropped_journal_look_held() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
        let stop = Arc::new(AtomicBool::new(false));
        let spawned = Arc::new(AtomicUsize::new(0));
        let spawner = std::thread::spawn({
            let (stop, spawned) = (stop.clone(), spawned.clone());
            move || {
                while !stop.load(Relaxed) {
                    let _ = std::process::Command::new("/bin/sh")
                        .args(["-c", "exit 0"])
                        .status();
                    spawned.fetch_add(1, Relaxed);
                }
            }
        });
        let dir = tempfile::tempdir().unwrap();
        // Without the patience, about one in a hundred openings fails.
        while spawned.load(Relaxed) < 100 {
            drop(Journal::open_with(dir.path(), &mut Fake::default()).unwrap());
        }
        stop.store(true, Relaxed);
        spawner.join().unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_handed_over_journal_is_adopted_without_reverting() {
        let dir = tempfile::tempdir().unwrap();
        let (journal, _) = Journal::open_with(dir.path(), &mut Fake::default()).unwrap();
        journal.record(rule(9000)).unwrap();
        let fd = journal.hand_over().unwrap();
        let adopted = Journal::adopt(dir.path(), fd).unwrap();
        assert_eq!(adopted.changes(), [rule(9000)]);
        // Recorded by the old process before it stopped: seen after a reload.
        journal.record(resolv()).unwrap();
        adopted.reload().unwrap();
        assert_eq!(adopted.changes(), [rule(9000), resolv()]);
        drop(journal);
        // The lock lives on with the adopted descriptor.
        let err = Journal::open_with(dir.path(), &mut Fake::default()).unwrap_err();
        assert!(matches!(err, Error::JournalInUse(_)), "{err}");
        let id = adopted.record(rule(9001)).unwrap();
        assert!(id.0 >= 3, "{id:?}");
        // A descriptor of another file is refused.
        let other = File::open(dir.path()).unwrap();
        assert!(Journal::adopt(dir.path(), other.into()).is_err());
    }

    #[test]
    fn missing_state_directory_is_nothing_to_clean() {
        let dir = tempfile::tempdir().unwrap();
        let report = cleanup_with(&dir.path().join("absent"), &mut Fake::default()).unwrap();
        assert!(report.is_clean() && report.reverted.is_empty());
        assert!(!dir.path().join("absent").exists());
    }

    #[test]
    fn corrupt_journal_is_an_error_and_kept() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(JOURNAL_FILE);
        fs::write(&path, b"{not json").unwrap();
        let err = cleanup_with(dir.path(), &mut Fake::default()).unwrap_err();
        assert!(err.to_string().contains("parse the journal"), "{err}");
        assert!(path.exists());
        // An empty file (as a power loss can leave) is an empty journal.
        fs::write(&path, b"").unwrap();
        assert!(
            cleanup_with(dir.path(), &mut Fake::default())
                .unwrap()
                .is_clean()
        );
    }

    #[test]
    fn descriptions() {
        assert_eq!(
            rule(9000).to_string(),
            "IPv6 rule at priority 9000: not fwmark 0x5256 unreachable"
        );
        assert_eq!(resolv().to_string(), "rewritten /etc/resolv.conf");
    }
}
