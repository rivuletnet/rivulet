//! Keep Setup and its files outside the live installation until it succeeds.
//! The worker is a separate copy of the current kernel, not an SCM child
//! that must itself exit before the service can be stopped.
use crate::{
    paths::{Overrides, Paths, Platform, ProcessEnv},
    service::NAME,
};
use rivulet_engine::{Engine, Installer};
use rivulet_windows::{
    fs as secure,
    service::{self, Manager},
    session, system,
};
use std::{
    fs::{self, File},
    io::{self, Seek, Write},
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

pub const WORKER: &str = "--apply-verified-update";
const STOP: Duration = Duration::from_secs(25);
const START: Duration = Duration::from_secs(30);
// Replace the service executable last. Only the first two parts are directories.
const PARTS: [&str; 5] = [
    "docs",
    "App",
    "wintun.dll",
    "wintun-license.txt",
    "rivulet.exe",
];

fn paths() -> io::Result<Paths> {
    Paths::resolve(&Overrides::default(), &ProcessEnv, true, Platform::Windows)
        .map_err(io::Error::other)
}

fn program() -> io::Result<PathBuf> {
    let dir = system::program_files()?.join("Rivulet");
    if !session::is_system()
        || secure::others_can_change_dir(&dir, true)? != Some(false)
        || !dir.join("App/licenses/agreement.txt").is_file()
    {
        return Err(io::Error::other("not an installed Rivulet service"));
    }
    Ok(dir)
}

pub fn register(engine: &Engine, exe: &Path, supervisor: Option<u32>, state: &Path) {
    let installed = || -> io::Result<bool> {
        let program = program()?.join("rivulet.exe");
        let manager = Manager::new(NAME);
        Ok(secure::path_id(exe)? == secure::path_id(&program)?
            && paths()?.state_dir == state
            && supervisor.is_some()
            && manager.query()?.is_some_and(|s| s.pid == supervisor))
    };
    if installed().unwrap_or(false) {
        let updates = state.join("updates");
        if secure::is_private(&updates).unwrap_or(false)
            && let Ok(dir) = program()
        {
            let _ = cleanup(&dir, &updates);
        }
        engine.set_installer(launch, interactive);
    }
}

// Separate from the service executables and from the SYSTEM-only cache.
// The originating version lets a new installation retire the copy even
// when it was installed by the interactive wizard instead of our worker.
const SETUPS: &str = "Installers";

const SETUP_PREFIX: &str = concat!("Rivulet-Setup-from-", env!("CARGO_PKG_VERSION"), "-");

fn setup_name(hash: &str) -> String {
    format!("{SETUP_PREFIX}{hash}.exe")
}

fn interactive(release: &rivulet_control::types::AppRelease) -> Option<PathBuf> {
    let dir = program().ok()?.join(SETUPS);
    let path = dir.join(setup_name(&release.sha256));
    (path.is_file()
        && secure::others_can_change_dir(&dir, true).ok()? == Some(false)
        && !secure::others_can_change_file(&path).ok()?)
    .then_some(path)
}

pub(crate) fn retire_setups(dir: &Path, keep: Option<&str>) {
    let setups = dir.join(SETUPS);
    if secure::others_can_change_dir(&setups, true).ok() != Some(Some(false)) {
        return;
    }
    secure::remove_displaced(&setups);
    if let Ok(entries) = setups.read_dir() {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with("Rivulet-Setup-from-")
                && name.ends_with(".exe")
                && !keep.is_some_and(|prefix| name.starts_with(prefix))
            {
                let _ = secure::displace(&entry.path());
            }
        }
    }
    let _ = fs::remove_dir(setups);
}

fn publish_setup(dir: &Path, installer: &mut Installer) -> io::Result<()> {
    let setups = dir.join(SETUPS);
    if secure::others_can_change_dir(&setups, true)?.is_none() {
        fs::create_dir(&setups)?;
        secure::secure_programs(&setups)?;
    }
    if secure::others_can_change_dir(&setups, true)? != Some(false) {
        return Err(io::Error::other("unsafe interactive installer directory"));
    }
    // Copy the already verified open handle, never a path provided by RPC.
    installer.file.rewind()?;
    let mut copy = tempfile::NamedTempFile::new_in(&setups)?;
    io::copy(&mut installer.file, &mut copy)?;
    copy.as_file().sync_all()?;
    secure::secure_programs(copy.path())?;
    if secure::others_can_change_file(copy.path())? {
        return Err(io::Error::other("unsafe interactive installer permissions"));
    }
    let name = setup_name(&installer.sha256);
    copy.persist(setups.join(&name)).map_err(|e| e.error)?;
    retire_setups(dir, Some(&name));
    Ok(())
}

fn launch(installer: &Installer) -> io::Result<()> {
    let dir = program()?;
    let updates = paths()?.state_dir.join("updates");
    if installer.path.parent() != Some(&updates) || !secure::is_private(&updates)? {
        return Err(io::Error::other("unsafe installer location"));
    }
    let runner = updates.join("service-updater.exe");
    let _ = fs::remove_file(&runner);
    let mut out = File::create_new(&runner)?;
    io::copy(&mut File::open(dir.join("rivulet.exe"))?, &mut out)?;
    out.sync_all()?;
    drop(out);
    session::start_worker(&runner, WORKER, &updates)
}

fn install_lock(updates: &Path) -> io::Result<File> {
    let lock = File::options()
        .write(true)
        .create(true)
        .truncate(false)
        .open(updates.join("install.lock"))?;
    lock.try_lock().map_err(io::Error::other)?;
    Ok(lock)
}

/// Manual installation and the independently launched worker both
/// rename the running executable. They must never race each other's undo.
pub(crate) fn lock_program(state: &Path) -> io::Result<File> {
    fs::create_dir_all(state)?;
    let updates = state.join("updates");
    secure::secure_dir(&updates)?;
    install_lock(&updates)
}

fn cleanup(dir: &Path, updates: &Path) -> io::Result<()> {
    // A worker restarts the service before it can decide whether to roll back.
    let _lock = install_lock(updates)?;
    if updates.join("install-error").try_exists()?
        || !PARTS.iter().all(|name| dir.join(name).exists())
    {
        return Ok(());
    }
    retire_setups(dir, Some(SETUP_PREFIX));
    for entry in dir.read_dir()? {
        let entry = entry?;
        if entry.file_name().to_string_lossy().starts_with(".update-")
            && entry.file_type()?.is_dir()
        {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
    Ok(())
}

pub fn worker() -> io::Result<()> {
    let state = paths()?.state_dir;
    let updates = state.join("updates");
    if !session::is_system()
        || !secure::is_private(&updates)?
        || secure::path_id(&std::env::current_exe()?)?
            != secure::path_id(&updates.join("service-updater.exe"))?
    {
        return Err(io::Error::other("not the system update worker"));
    }
    let _lock = install_lock(&updates)?;
    let report = updates.join("install-error");
    let _ = fs::remove_file(&report);
    let result = apply(&state);
    if let Err(e) = &result {
        fs::write(&report, e.to_string())?;
    }
    result
}

fn apply(state: &Path) -> io::Result<()> {
    let dir = program()?;
    let mut installer = rivulet_engine::verified_installer(state)?;
    let reserve = installer
        .file
        .metadata()?
        .len()
        .saturating_mul(4)
        .max(512 << 20);
    if secure::free_space(&dir)? < reserve {
        return Err(io::Error::new(
            io::ErrorKind::StorageFull,
            "not enough space to stage the Windows update",
        ));
    }
    let work = tempfile::Builder::new()
        .prefix(".update-")
        .tempdir_in(&dir)?;
    let stage = work.path().join("new");
    let backup = work.path().join("previous");
    fs::create_dir(&backup)?;
    let status = Command::new(&installer.path)
        .args([
            "/VERYSILENT",
            "/SUPPRESSMSGBOXES",
            "/NORESTART",
            "/ACCEPTLICENSES=1",
            "/SERVICEUPDATE=1",
        ])
        .arg(format!("/DIR={}", stage.display()))
        .current_dir(work.path())
        .status()?;
    if !status.success() {
        return Err(io::Error::other(format!("Windows Setup failed ({status})")));
    }
    let app = stage.join("App");
    if fs::read(app.join("licenses/agreement.txt"))?
        != fs::read(dir.join("App/licenses/agreement.txt"))?
    {
        return publish_setup(&dir, &mut installer);
    }
    drop(installer.file);
    for name in &PARTS[2..] {
        fs::copy(app.join(name), stage.join(name))?;
    }
    copy_docs(&app.join("docs"), &stage.join("docs"))?;
    let exe = app.join("rivulet.exe");
    let output = Command::new(&exe).arg("--version").output()?;
    if !output.status.success()
        || String::from_utf8_lossy(&output.stdout)
            .trim()
            .split('+')
            .next()
            != Some(&format!("rivulet {}", installer.version))
    {
        return Err(io::Error::other("unexpected installed kernel version"));
    }
    secure::secure_programs(&stage)?;
    let paths = paths()?;
    let sessions = session::close_application(&dir.join("App/RivuletApp.exe"))?;
    let manager = Manager::new(NAME);
    let result = replace(
        &manager,
        &dir,
        &stage,
        &backup,
        &installer.version,
        &paths,
        None,
    )
    .map(|_| ());
    finish(work, &backup, result.is_ok());
    if result.is_ok() {
        retire_setups(&dir, None);
    }
    for app in sessions {
        if let Err(e) = app.reopen()
            && let Ok(mut log) = File::options()
                .append(true)
                .create(true)
                .open(paths.config_dir.join("log/rivulet.log"))
        {
            let _ = writeln!(log, "WARN update: could not reopen the app: {e}");
        }
    }
    result
}

fn finish(work: tempfile::TempDir, backup: &Path, success: bool) {
    if !success
        && !backup
            .read_dir()
            .is_ok_and(|mut entries| entries.next().is_none())
    {
        // Never let temporary-directory cleanup discard an unrecovered backup.
        let _ = work.keep();
    } else if work.close().is_err() {
        // The old supervisor can keep the displaced image mapped until
        // shutdown. Its deletion is already scheduled before these directories.
        let _ = secure::delete_at_restart(backup);
        if let Some(dir) = backup.parent() {
            let _ = secure::delete_at_restart(dir);
        }
    }
}

fn copy_docs(from: &Path, to: &Path) -> io::Result<()> {
    fs::create_dir(to)?;
    for entry in from.read_dir()? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_docs(&entry.path(), &target)?;
        } else {
            fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

struct Files<'a> {
    dir: &'a Path,
    stage: &'a Path,
    backup: &'a Path,
    moved: Vec<(&'static str, bool)>,
}

impl Files<'_> {
    fn install(&mut self, manual: bool) -> io::Result<()> {
        for name in PARTS {
            if manual
                && (name == "App"
                    || (name.starts_with("wintun") && !self.stage.join(name).try_exists()?))
            {
                continue;
            }
            let live = self.dir.join(name);
            let existed = live.try_exists()?;
            if existed {
                fs::rename(&live, self.backup.join(name))?;
            }
            self.moved.push((name, existed));
            if !manual || name != "docs" || self.stage.join(name).try_exists()? {
                fs::rename(self.stage.join(name), live)?;
            }
        }
        Ok(())
    }
    fn restore(self) -> io::Result<()> {
        for (name, existed) in self.moved.into_iter().rev() {
            let live = self.dir.join(name);
            if live.try_exists()? {
                fs::rename(&live, self.stage.join(name))?;
            }
            if existed {
                fs::rename(self.backup.join(name), live)?;
            }
        }
        Ok(())
    }
}

pub(crate) struct Manual<'a> {
    pub desired: &'a service::Definition<'a>,
    pub prior: Option<&'a service::State>,
    pub restart: bool,
}

#[derive(Debug)]
pub(crate) enum Installation {
    Installed,
    Started,
    HandedOver,
    Restarted(String),
}

/// Setup has already placed App; a standalone service install must not
/// touch it. Stage all the other parts before disturbing a running service.
pub(crate) fn install_service(
    exe: &Path,
    dir: &Path,
    paths: &Paths,
    manager: &Manager<'_>,
    manual: Manual<'_>,
) -> io::Result<Installation> {
    fs::create_dir_all(dir)?;
    secure::secure_programs(dir)?;
    let work = tempfile::Builder::new()
        .prefix(".update-")
        .tempdir_in(dir)?;
    let stage = work.path().join("new");
    let backup = work.path().join("previous");
    fs::create_dir(&stage)?;
    fs::create_dir(&backup)?;
    let source = exe
        .parent()
        .ok_or_else(|| io::Error::other("missing executable directory"))?;
    if source.join("docs/index.md").is_file() {
        copy_docs(&source.join("docs"), &stage.join("docs"))?;
    }
    for name in &PARTS[2..4] {
        let from = source.join(name);
        if from.try_exists()? {
            fs::copy(from, stage.join(name))?;
        }
    }
    fs::copy(exe, stage.join("rivulet.exe"))?;
    secure::secure_programs(&stage)?;
    let result = replace(
        manager,
        dir,
        &stage,
        &backup,
        env!("CARGO_PKG_VERSION"),
        paths,
        Some(manual),
    );
    if result.is_ok() {
        retire_setups(dir, Some(SETUP_PREFIX));
    }
    finish(work, &backup, result.is_ok());
    result
}

fn running_kernel(pipe: &Path) -> io::Result<rivulet_control::types::DaemonInfo> {
    use rivulet_control::{Client, methods::DaemonInfoMethod, types::Empty};
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            tokio::time::timeout(Duration::from_secs(5), async {
                let mut client = Client::connect(pipe).await?;
                client.call::<DaemonInfoMethod>(&Empty {}).await
            })
            .await
            .map_err(|_| io::Error::other("kernel did not answer"))?
            .map_err(io::Error::other)
        })
}

impl Manual<'_> {
    /// Only the running supervisor with exactly these paths and options
    /// can keep supervising the incoming process without reconfiguration.
    fn candidate(&self, paths: &Paths) -> Result<u32, Installation> {
        let Some(prior) = self.prior else {
            return Err(Installation::Installed);
        };
        if prior.state != "running" {
            return Err(Installation::Started);
        }
        let restart = |why: &str| Installation::Restarted(why.to_owned());
        if self.restart {
            return Err(restart("requested by --restart"));
        }
        if self.desired.command != prior.command {
            return Err(restart("the service command or arguments changed"));
        }
        let info = running_kernel(&paths.socket)
            .map_err(|e| restart(&format!("could not query the running kernel: {e}")))?;
        if !info.features.iter().any(|f| f == "daemon.upgrade") || info.handover_version.is_none() {
            return Err(restart("the running kernel does not support handover"));
        }
        if info.handover_version != Some(rivulet_engine::upgrade::VERSION) {
            return Err(restart("incompatible handover versions"));
        }
        if !crate::supervise::read_status(&paths.state_dir).is_some_and(|status| {
            prior.pid == Some(status.pid) && status.kernel_pid == Some(info.pid)
        }) {
            return Err(restart("the kernel is not the one watched by the service"));
        }
        Ok(info.pid)
    }
}

fn replace(
    manager: &Manager<'_>,
    dir: &Path,
    stage: &Path,
    backup: &Path,
    version: &str,
    paths: &Paths,
    manual: Option<Manual<'_>>,
) -> io::Result<Installation> {
    let mut files = Files {
        dir,
        stage,
        backup,
        moved: Vec::new(),
    };
    let before = manual.as_ref().map(|m| m.candidate(paths));
    let registry = system::installed_version()?;
    let mut restarting = false;
    let mut registered = false;
    let mut changed = false;
    let swap = || -> io::Result<Installation> {
        files.install(manual.is_some())?;
        // Setup may already have recorded the new version. Standalone
        // installs have no uninstall entry. Never invent one.
        if manual.is_none() || registry.as_deref().is_some_and(|old| old != version) {
            system::set_installed_version(version)?;
            registered = true;
        }
        let action = match before {
            Some(Err(action)) => action,
            candidate => {
                let pid = candidate.and_then(Result::ok);
                match hand_over(version, &paths.socket, &dir.join("rivulet.exe"), pid) {
                    Ok(true) => return Ok(Installation::HandedOver),
                    Ok(false) => Installation::Restarted("incompatible handover versions".into()),
                    Err(e) if manual.is_some() => {
                        Installation::Restarted(format!("handover failed: {e}"))
                    }
                    Err(e) => return Err(e),
                }
            }
        };
        restarting = true;
        manager.stop(manual.as_ref().map_or(STOP, |m| m.desired.stop_timeout))?;
        if let Some(m) = &manual {
            changed = true;
            manager.install(m.desired)?;
        }
        manager.start(START)?;
        wait_for_kernel(version, &paths.socket, None)?;
        Ok(action)
    };
    match swap() {
        Ok(action) => {
            // During a handover the old supervisor still runs this image.
            // Retire it without making success depend on deleting it.
            for name in &PARTS[2..] {
                let _ = secure::displace(&backup.join(name));
            }
            Ok(action)
        }
        Err(e) => {
            let rollback = || -> io::Result<()> {
                // Try every recovery step. A failed stop or registry write
                // must not prevent restoring the image or trying to start it.
                let mut restored = if restarting {
                    manager.stop(STOP)
                } else {
                    Ok(())
                };
                restored = restored.and(files.restore());
                if changed && let Some(m) = &manual {
                    restored = restored.and(match m.prior {
                        Some(old) => manager.install(&service::Definition {
                            command: &old.command,
                            ..m.desired.clone()
                        }),
                        None => manager.delete(),
                    });
                }
                if restarting
                    && manual
                        .as_ref()
                        .is_none_or(|m| m.prior.is_some_and(|s| s.state == "running"))
                {
                    restored = restored.and(manager.start(START));
                }
                if registered && let Some(old) = registry {
                    restored = restored.and(system::set_installed_version(&old));
                }
                if manual.is_none() {
                    wait_for_kernel(env!("CARGO_PKG_VERSION"), &paths.socket, None)?;
                }
                restored
            };
            match rollback() {
                Ok(()) => Err(io::Error::other(format!(
                    "update failed, previous installation restored: {e}"
                ))),
                Err(why) => Err(io::Error::other(format!(
                    "update failed: {e}; rollback failed: {why}"
                ))),
            }
        }
    }
}

/// Distinguish an explicit protocol mismatch from other handover failures.
/// Only an interactive service install can restart for the latter.
fn hand_over(version: &str, pipe: &Path, target: &Path, previous: Option<u32>) -> io::Result<bool> {
    use rivulet_control::{ClientError, ReasonCode};
    match crate::service::request_handover(pipe, target) {
        Ok(result) => crate::service::wait_for_kernel(version, pipe, |pid| pid == result.new_pid)
            .map(|()| true),
        Err(ClientError::Remote(error))
            if error.reason_code == Some(ReasonCode::ServiceHandoverIncompatible) =>
        {
            Ok(false)
        }
        Err(e @ ClientError::Remote(_)) => Err(io::Error::other(e)),
        // Losing the original pipe need not mean the handover failed.
        Err(e) => wait_for_kernel(version, pipe, previous)
            .map(|()| true)
            .map_err(|_| io::Error::other(e)),
    }
}

fn wait_for_kernel(version: &str, pipe: &Path, previous: Option<u32>) -> io::Result<()> {
    crate::service::wait_for_kernel(version, pipe, |pid| Some(pid) != previous)
}

#[test]
fn cleanup_waits_for_worker_and_intact_installation() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    let updates = dir.join("updates");
    let work = dir.join(".update-test");
    fs::create_dir(&updates).unwrap();
    fs::create_dir(&work).unwrap();
    fs::write(dir.join(".update-file"), b"keep").unwrap();
    cleanup(dir, &updates).unwrap();
    assert!(work.exists());
    for name in PARTS {
        fs::write(dir.join(name), "new").unwrap();
    }
    let lock = install_lock(&updates).unwrap();
    assert!(cleanup(dir, &updates).is_err());
    assert!(work.exists());
    drop(lock);
    fs::write(updates.join("install-error"), "failed").unwrap();
    cleanup(dir, &updates).unwrap();
    assert!(work.exists());
    fs::remove_file(updates.join("install-error")).unwrap();
    cleanup(dir, &updates).unwrap();
    assert!(!work.exists());
    assert!(updates.exists() && dir.join(".update-file").is_file());
}

#[test]
fn restores_the_app_and_running_kernel_on_install_or_handover_failure() {
    for partial in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let stage = dir.join("stage");
        let backup = dir.join("backup");
        fs::create_dir(&stage).unwrap();
        fs::create_dir(&backup).unwrap();
        for name in PARTS {
            if name == "App" || name == "docs" {
                fs::create_dir(dir.join(name)).unwrap();
                fs::write(dir.join(name).join("old"), "old").unwrap();
                fs::create_dir(stage.join(name)).unwrap();
            } else {
                fs::write(dir.join(name), "old").unwrap();
                if !partial || name != "rivulet.exe" {
                    fs::write(stage.join(name), "new").unwrap();
                }
            }
        }
        let mut files = Files {
            dir,
            stage: &stage,
            backup: &backup,
            moved: Vec::new(),
        };
        assert_eq!(files.install(false).is_err(), partial);
        assert!(!dir.join("App/old").exists());
        files.restore().unwrap();
        for name in PARTS {
            let path = dir.join(name);
            let original = if path.is_dir() {
                path.join("old")
            } else {
                path
            };
            assert_eq!(fs::read(original).unwrap(), b"old");
        }
        assert!(backup.read_dir().unwrap().next().is_none());
    }
}

#[test]
fn publishes_only_the_open_verified_file_and_retires_it_after_upgrade() {
    if !rivulet_windows::user::is_elevated() {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    let source = dir.join("verified.exe");
    fs::write(&source, b"verified").unwrap();
    let mut installer = Installer {
        path: dir.join("unused"),
        file: File::open(source).unwrap(),
        version: "10.0.0".into(),
        sha256: "a".repeat(64),
    };
    installer.file.seek(io::SeekFrom::End(0)).unwrap();
    publish_setup(dir, &mut installer).unwrap();
    let path = dir.join(SETUPS).join(setup_name(&installer.sha256));
    assert_eq!(fs::read(&path).unwrap(), b"verified");
    assert!(!secure::others_can_change_file(&path).unwrap());
    assert!(!secure::is_private(&path).unwrap());
    retire_setups(dir, Some("Rivulet-Setup-from-10.0.0-"));
    assert!(!path.exists());
}

#[test]
fn a_service_install_replaces_docs_but_leaves_the_app_and_missing_companions_alone() {
    for docs in [true, false] {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let stage = dir.join("new");
        let backup = dir.join("previous");
        fs::create_dir(&stage).unwrap();
        fs::create_dir(&backup).unwrap();
        fs::create_dir(dir.join("docs")).unwrap();
        fs::write(dir.join("docs/gone.md"), "old").unwrap();
        for file in ["rivulet.exe", "wintun.dll", "App"] {
            fs::write(dir.join(file), "old").unwrap();
        }
        fs::write(stage.join("rivulet.exe"), "new").unwrap();
        if docs {
            fs::create_dir_all(stage.join("docs/start")).unwrap();
            fs::write(stage.join("docs/start/cli.md"), "cli").unwrap();
        }
        let mut files = Files {
            dir,
            stage: &stage,
            backup: &backup,
            moved: Vec::new(),
        };
        files.install(true).unwrap();
        assert!(!dir.join("docs/gone.md").exists());
        assert_eq!(dir.join("docs").exists(), docs);
        if docs {
            assert_eq!(fs::read(dir.join("docs/start/cli.md")).unwrap(), b"cli");
        }
        assert_eq!(fs::read(dir.join("App")).unwrap(), b"old");
        assert_eq!(fs::read(dir.join("wintun.dll")).unwrap(), b"old");
        assert_eq!(fs::read(dir.join("rivulet.exe")).unwrap(), b"new");
        files.restore().unwrap();
        assert_eq!(fs::read(dir.join("docs/gone.md")).unwrap(), b"old");
        assert_eq!(fs::read(dir.join("rivulet.exe")).unwrap(), b"old");
    }
}
