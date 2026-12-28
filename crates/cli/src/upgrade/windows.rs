//! Private service pipes. A pipe name alone is never evidence of identity:
//! the service and the two kernels also check the other process's PID.
use super::*;
use rivulet_control::system_pipe_instance as listen;
use rivulet_windows::{fs as secure, service::Manager, session, system, user};
use std::{
    fs::File,
    io::{self, Read, Write},
    os::windows::io::AsHandle,
    sync::OnceLock,
};
use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeClient, NamedPipeServer};

static SUPERVISOR: OnceLock<u32> = OnceLock::new();

pub(crate) fn service_pid() -> Option<u32> {
    if !session::is_system() {
        return None;
    }
    Manager::new(crate::service::NAME).query().ok()??.pid
}

pub(crate) fn attach(pid: u32) {
    if service_pid() == Some(pid) {
        SUPERVISOR.set(pid).expect("one service per process");
        rivulet_tun::set_windows_owner(acquire);
    }
}

pub(crate) fn pipe(kind: &str, pid: u32) -> PathBuf {
    PathBuf::from(format!(r"\\.\pipe\Rivulet-{kind}-{pid}"))
}

pub(crate) struct Listener {
    path: PathBuf,
    next: tokio::sync::Mutex<NamedPipeServer>,
}
impl Listener {
    pub(crate) fn new(path: &Path) -> io::Result<Self> {
        Ok(Self {
            path: path.to_owned(),
            next: tokio::sync::Mutex::new(listen(path, true)?),
        })
    }
    pub(crate) async fn accept(&self) -> io::Result<NamedPipeServer> {
        // Keep the listening instance alive if select! cancels connect.
        let mut next = self.next.lock().await;
        let result = next.connect().await;
        let pipe = std::mem::replace(&mut *next, listen(&self.path, false)?);
        result.map(|()| pipe)
    }
}

fn acquire(request: rivulet_tun::LeaseRequest) -> io::Result<File> {
    let pid = *SUPERVISOR.get().ok_or(io::ErrorKind::NotConnected)?;
    let path = pipe("owner", pid);
    let start = std::time::Instant::now();
    let mut file = loop {
        match File::options().read(true).write(true).open(&path) {
            Err(e) if e.raw_os_error() == Some(231) && start.elapsed() < Duration::from_secs(3) => {
                std::thread::sleep(Duration::from_millis(2))
            }
            result => break result?,
        }
    };
    user::check_server(file.as_handle(), pid)?;
    let body = serde_json::to_vec(&request).map_err(io::Error::other)?;
    file.write_all(&(body.len() as u32).to_be_bytes())?;
    file.write_all(&body)?;
    let mut status = [0];
    file.read_exact(&mut status)?;
    if status[0] != 0 {
        let mut error = String::new();
        file.take(4096).read_to_string(&mut error)?;
        return Err(io::Error::other(error));
    }
    Ok(file)
}

pub(super) struct Rendezvous {
    pub path: PathBuf,
    pub listener: NamedPipeServer,
}
impl Rendezvous {
    pub fn bind(_: &Path) -> Result<Self, String> {
        let path = pipe("handover", std::process::id());
        let listener = listen(&path, true).map_err(|e| e.to_string())?;
        Ok(Self { path, listener })
    }
}

pub(super) fn supervisor() -> io::Result<NamedPipeClient> {
    let pid = *SUPERVISOR.get().ok_or(io::ErrorKind::NotConnected)?;
    let client = ClientOptions::new().open(pipe("supervisor", pid))?;
    user::check_server(client.as_handle(), pid)?;
    Ok(client)
}

pub(super) fn connect(path: &Path) -> Result<Channel, String> {
    let pid = path
        .to_str()
        .and_then(|s| s.rsplit_once('-'))
        .and_then(|(_, n)| n.parse::<u32>().ok())
        .filter(|&pid| path == pipe("handover", pid) && SUPERVISOR.get().is_some())
        .ok_or("invalid service handover pipe")?;
    let client = ClientOptions::new().open(path).map_err(|e| e.to_string())?;
    user::check_server(client.as_handle(), pid).map_err(|e| e.to_string())?;
    Ok(Channel::new(client, pid))
}

/// Only administrator-staged executables directly in the protected service
/// directory. Neither a console user nor a remote caller may supply code.
pub(crate) fn checked_binary(path: &Path) -> Result<PathBuf, RpcError> {
    let check = || -> io::Result<PathBuf> {
        let dir = system::program_files()?.join("Rivulet");
        let binary = path.canonicalize()?;
        let canonical = dir.canonicalize()?;
        if !binary
            .parent()
            .is_some_and(|p| p.as_os_str().eq_ignore_ascii_case(canonical.as_os_str()))
            || !binary
                .extension()
                .is_some_and(|s| s.eq_ignore_ascii_case("exe"))
            || secure::others_can_change_dir(&dir, true)? != Some(false)
            || secure::others_can_change_file(&binary)?
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(binary)
    };
    check().map_err(|e| permission_denied(format!("not a protected service executable: {e}")))
}

pub(super) struct Previous {
    target: PathBuf,
    backup: PathBuf,
}
impl Previous {
    pub fn install(source: &Path, target: &Path) -> Result<Self, RpcError> {
        let source = checked_binary(source)?;
        let target = checked_binary(target)?;
        let copy = || -> io::Result<Self> {
            if secure::path_id(&source)? == secure::path_id(&target)? {
                return Err(io::Error::other(
                    "the source and service executable are the same file",
                ));
            }
            let dir = target.parent().unwrap();
            secure::remove_displaced(dir);
            let mut staged = tempfile::NamedTempFile::new_in(dir)?;
            io::copy(&mut File::open(source)?, &mut staged)?;
            staged.as_file().sync_all()?;
            let started = rivulet_windows::process::Process::current()?.started()?;
            let backup = target.with_file_name(format!("rivulet.previous-{started}"));
            std::fs::rename(&target, &backup)?;
            let previous = Self { target, backup };
            staged
                .persist_noclobber(&previous.target)
                .map_err(|e| e.error)?;
            Ok(previous)
        };
        copy().map_err(|e| upgrade_failure("install", e.to_string()))
    }
    pub fn commit(mut self) {
        let backup = std::mem::take(&mut self.backup);
        if let Err(e) = secure::displace(&backup) {
            tracing::warn!("cannot retire {}: {e}", backup.display());
        }
    }
}
impl Drop for Previous {
    fn drop(&mut self) {
        if !self.backup.as_os_str().is_empty()
            && let Err(e) = secure::displace(&self.target)
                .and_then(|()| std::fs::rename(&self.backup, &self.target))
        {
            tracing::error!("cannot recover the previous kernel: {e}");
        }
    }
}
