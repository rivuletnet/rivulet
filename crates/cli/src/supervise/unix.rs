//! Unix: the kernel is told with signals, and can be replaced by a new one
//! (an upgrade) through the supervisor socket.
use super::{Kernel, Reporter, Status, forward_lines};
use crate::{
    Failure,
    args::SuperviseArgs,
    block::Keeper,
    signals::{Sig, Signals},
    upgrade::SUPERVISOR_SOCKET,
};
use std::{
    collections::VecDeque,
    os::fd::{AsFd, AsRawFd, OwnedFd},
    path::{Path, PathBuf},
    process::{ExitStatus, Stdio},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::BufReader,
    process::Child,
    time::{sleep, timeout},
};
use tracing::{error, info, warn};

pub(super) const RETRY: &str = "SIGHUP tries again";

/// The service manager ends the kernel with its supervisor.
pub(super) fn end_orphan(_: &Status, _: &Path) {}

/// Time between looks at the service's apps while no kernel runs.
const IDLE_CHECK: Duration = Duration::from_secs(20);

/// Time between the signals to a kernel that is not to wait for its flows.
const AGAIN: Duration = Duration::from_millis(200);

/// A kernel: one this supervisor started, or one it took over when it was
/// replaced by a new executable (an upgrade).
pub(super) struct Proc {
    pub pid: u32,
    /// Started here.
    child: Option<Child>,
    /// Taken over: its exit status, from a thread waiting for it.
    exit: Option<tokio::sync::oneshot::Receiver<ExitStatus>>,
    /// A duplicate of the pipe of its standard error, handed to a new
    /// supervisor executable.
    stderr: Option<OwnedFd>,
    /// Its last lines of standard error.
    pub kept: Arc<Mutex<VecDeque<String>>>,
    /// Its exit status, once it exited.
    status: Option<ExitStatus>,
}

impl Proc {
    pub fn spawn(
        exe: &Path,
        args: Vec<std::ffi::OsString>,
        keeper: &Keeper,
    ) -> std::io::Result<Self> {
        let mut command = crate::relaunch::kernel_command(exe);
        keeper.pass(command.as_std_mut());
        let mut child = command
            .args(args)
            .stdin(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        let pid = child.id().unwrap_or_default();
        let kept = Arc::new(Mutex::new(VecDeque::new()));
        let mut stderr = None;
        if let Some(pipe) = child.stderr.take() {
            stderr = pipe.as_fd().try_clone_to_owned().ok();
            forward_lines(BufReader::new(pipe), kept.clone());
        }
        Ok(Self {
            pid,
            child: Some(child),
            exit: None,
            stderr,
            kept,
            status: None,
        })
    }

    /// Takes over a kernel this process's previous executable started.
    fn adopt(pid: u32, stderr: Option<OwnedFd>) -> std::io::Result<Self> {
        let kept = Arc::new(Mutex::new(VecDeque::new()));
        let mut dup = None;
        if let Some(fd) = stderr {
            dup = fd.try_clone().ok();
            let _ = rustix::io::fcntl_setfd(&fd, rustix::io::FdFlags::CLOEXEC);
            let pipe = tokio::net::unix::pipe::Receiver::from_owned_fd(fd)?;
            forward_lines(BufReader::new(pipe), kept.clone());
        }
        let (tx, rx) = tokio::sync::oneshot::channel();
        let raw = i32::try_from(pid)
            .ok()
            .and_then(rustix::process::Pid::from_raw)
            .ok_or_else(|| std::io::Error::other(format!("invalid process ID {pid}")))?;
        std::thread::Builder::new()
            .name("kernel-wait".into())
            .spawn(move || {
                use std::os::unix::process::ExitStatusExt;
                let status = loop {
                    match rustix::process::waitpid(Some(raw), rustix::process::WaitOptions::empty())
                    {
                        Ok(Some((_, status))) => break ExitStatus::from_raw(status.as_raw()),
                        Err(rustix::io::Errno::INTR) => continue,
                        // Not ours, or gone already.
                        Ok(None) | Err(_) => break ExitStatus::from_raw(0),
                    }
                };
                let _ = tx.send(status);
            })?;
        Ok(Self {
            pid,
            child: None,
            exit: Some(rx),
            stderr: dup,
            kept,
            status: None,
        })
    }

    pub async fn wait(&mut self) -> std::io::Result<ExitStatus> {
        if let Some(status) = self.status {
            return Ok(status);
        }
        let status = match (&mut self.child, &mut self.exit) {
            (Some(child), _) => child.wait().await?,
            (None, Some(exit)) => exit
                .await
                .map_err(|_| std::io::Error::other("the waiting thread ended"))?,
            (None, None) => std::future::pending().await,
        };
        self.status = Some(status);
        Ok(status)
    }

    fn signal(&self, signal: rustix::process::Signal) {
        send(self.pid, signal);
    }

    /// Ends it at once.
    pub fn kill(&self) {
        self.signal(rustix::process::Signal::KILL);
    }

    /// Asks it to stop and waits up to `limit`, then kills it.
    pub async fn stop(&mut self, limit: Duration) {
        self.signal(rustix::process::Signal::TERM);
        if timeout(limit, self.wait()).await.is_err() {
            warn!(
                "supervisor: kernel {} did not stop within {} s; killing it",
                self.pid,
                limit.as_secs()
            );
            self.kill();
            let _ = self.wait().await;
        }
    }

    /// As [`Self::stop`], but the kernel does not wait for its open flows when
    /// the service goes `for_good` or another signal to stop comes: a second
    /// SIGTERM ends its wait.
    pub async fn finish(&mut self, limit: Duration, for_good: bool, signals: &mut Signals) {
        let pid = self.pid;
        let mut at_once = for_good;
        let mut stopping = std::pin::pin!(self.stop(limit));
        loop {
            tokio::select! {
                biased;
                () = &mut stopping => return,
                // Repeated: two signals at once arrive as one.
                () = tokio::time::sleep(AGAIN), if at_once => {
                    send(pid, rustix::process::Signal::TERM);
                }
                signal = signals.next(), if !at_once => {
                    at_once = !matches!(signal, Sig::Hup);
                }
            }
        }
    }

    /// `<pid>` or `<pid>:<fd>` for a new supervisor executable, with the
    /// descriptor made inheritable.
    fn hand_over(&self) -> String {
        match &self.stderr {
            Some(fd) if rustix::io::fcntl_setfd(fd, rustix::io::FdFlags::empty()).is_ok() => {
                format!("{}:{}", self.pid, fd.as_raw_fd())
            }
            _ => self.pid.to_string(),
        }
    }
}

/// `<pid>` or `<pid>:<fd>`, from a previous supervisor executable.
fn parse_adopted(text: &str) -> Result<(u32, Option<OwnedFd>), Failure> {
    let invalid = || Failure::new(format!("invalid kernel to take over: {text}"));
    let (pid, fd) = match text.split_once(':') {
        Some((pid, fd)) => (pid, Some(fd)),
        None => (text, None),
    };
    let pid: u32 = pid.parse().map_err(|_| invalid())?;
    let fd = match fd {
        Some(fd) => {
            let raw: i32 = fd.parse().map_err(|_| invalid())?;
            crate::inherit::take(raw)
        }
        None => None,
    };
    Ok((pid, fd))
}

/// The kernel to watch and those finishing their flows, from a previous
/// supervisor executable.
pub(super) fn adopted(args: &SuperviseArgs) -> Result<(Option<Proc>, Vec<Proc>), Failure> {
    let mut draining = Vec::new();
    for text in &args.adopt_draining {
        let (pid, stderr) = parse_adopted(text)?;
        match Proc::adopt(pid, stderr) {
            Ok(proc) => draining.push(proc),
            Err(e) => warn!("supervisor: cannot watch the draining kernel {pid}: {e}"),
        }
    }
    let kernel = match &args.adopt_kernel {
        Some(text) => {
            let (pid, stderr) = parse_adopted(text)?;
            info!("supervisor: took over after an upgrade; watching kernel {pid}");
            Some(
                Proc::adopt(pid, stderr)
                    .map_err(|e| Failure::new(format!("cannot watch kernel {pid}: {e}")))?,
            )
        }
        None => None,
    };
    Ok((kernel, draining))
}

/// The socket a supervised kernel asks for an upgrade on.
pub(super) struct Rendezvous {
    path: PathBuf,
    listener: tokio::net::UnixListener,
}

pub(super) type Stream = tokio::net::UnixStream;

pub(super) fn authorized(stream: &Stream, _: &Reporter) -> bool {
    stream
        .peer_cred()
        .is_ok_and(|c| c.uid() == rustix::process::geteuid().as_raw())
}

impl Proc {
    pub(super) fn reload(&self) {
        self.signal(rustix::process::Signal::HUP);
    }
    pub(super) async fn abandon(&mut self) {
        self.stop(Duration::from_secs(5)).await;
    }
}

impl Rendezvous {
    pub(super) async fn accept(&self) -> std::io::Result<Stream> {
        self.listener.accept().await.map(|(s, _)| s)
    }

    /// Without it the kernel runs, but cannot be upgraded.
    pub fn new(runtime_dir: &Path) -> Option<Self> {
        Self::bind(runtime_dir)
            .inspect_err(|e| {
                warn!(
                    "supervisor: upgrades are not available: cannot create the supervisor socket: {e}"
                );
            })
            .ok()
    }

    fn bind(runtime_dir: &Path) -> std::io::Result<Self> {
        std::fs::create_dir_all(runtime_dir)?;
        let path = runtime_dir.join(SUPERVISOR_SOCKET);
        let _ = std::fs::remove_file(&path);
        let listener = tokio::net::UnixListener::bind(&path)?;
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
        Ok(Self { path, listener })
    }
}

impl Drop for Rendezvous {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Waits while no kernel runs, at most for `limit`; the signal that ended
/// the wait, SIGTERM also when the service's apps are gone. Meanwhile
/// `rivulet cleanup` can have traffic let through.
pub(super) async fn idle(
    limit: Option<Duration>,
    place: Option<&Rendezvous>,
    kernel: &Kernel,
    signals: &mut Signals,
    reporter: &Reporter,
) -> Option<Sig> {
    let over = async {
        match limit {
            Some(limit) => sleep(limit).await,
            None => std::future::pending().await,
        }
    };
    let abandoned = async { while timeout(IDLE_CHECK, kernel.abandoned()).await.is_err() {} };
    let serve = async {
        let Some(place) = place else {
            return std::future::pending().await;
        };
        loop {
            if let Ok((stream, _)) = place.listener.accept().await {
                super::watch::answer(stream, kernel, reporter).await;
            }
        }
    };
    tokio::select! {
        () = over => None,
        signal = signals.next() => Some(signal),
        () = abandoned => Some(Sig::Term),
        () = serve => None,
    }
}

/// Replaces this process with `binary`'s supervisor, which takes over the
/// kernels. Returns only if that fails.
pub(super) fn reexec(binary: &Path, kernel: &Proc, draining: &[Proc], keeper: &Keeper) {
    let mut adopt: Vec<std::ffi::OsString> =
        vec!["--adopt-kernel".into(), kernel.hand_over().into()];
    for proc in draining {
        adopt.push("--adopt-draining".into());
        adopt.push(proc.hand_over().into());
    }
    exec_supervisor(binary, adopt, keeper);
}

/// Replaces this process with `binary`'s supervisor. Returns only if that
/// fails.
pub(super) fn restart(binary: &Path, keeper: &Keeper) {
    exec_supervisor(binary, Vec::new(), keeper);
}

/// Replaces this process with `binary`'s supervisor, with this one's
/// arguments but `--adopt-*`, then `adopt`. Returns only if that fails.
fn exec_supervisor(binary: &Path, adopt: Vec<std::ffi::OsString>, keeper: &Keeper) {
    use std::os::unix::process::CommandExt;
    let mut args: Vec<std::ffi::OsString> = Vec::new();
    let mut skip = false;
    for arg in std::env::args_os().skip(1) {
        if skip {
            skip = false;
            continue;
        }
        if arg == "--adopt-kernel" || arg == "--adopt-draining" {
            skip = true;
            continue;
        }
        args.push(arg);
    }
    args.extend(adopt);
    info!("supervisor: continuing as {}", binary.display());
    let mut command = std::process::Command::new(binary);
    keeper.pass(&mut command);
    let error = command.args(&args).env_remove("RIVULET_LOG_LEVEL").exec();
    error!(
        "supervisor: cannot run {}: {error}; this supervisor goes on",
        binary.display()
    );
}

fn send(pid: u32, signal: rustix::process::Signal) {
    if let Some(pid) = i32::try_from(pid)
        .ok()
        .and_then(rustix::process::Pid::from_raw)
    {
        let _ = rustix::process::kill_process(pid, signal);
    }
}

/// Runs the supervisor. A service here is a process like any other.
pub(super) fn serve(run: impl FnOnce() -> Result<(), Failure>) -> Result<(), Failure> {
    run()
}

/// A service manager here does not wait to hear that a service runs.
pub(super) fn ready() {}

#[cfg(test)]
mod tests {
    use super::*;

    /// Stands in for a kernel with open flows: the first SIGTERM leaves it
    /// waiting, the second ends it.
    fn waiting() -> Proc {
        let script = "n=0; trap 'n=$((n+1)); [ $n -lt 2 ] || exit 0' TERM; echo up >&2; \
                      while :; do sleep 0.02; done";
        Proc::spawn(
            Path::new("/bin/sh"),
            vec!["-c".into(), script.into()],
            &Keeper::none(),
        )
        .unwrap()
    }

    #[tokio::test]
    async fn a_service_that_goes_for_good_does_not_wait_for_open_flows() {
        let mut signals = Signals::new().unwrap();
        let mut proc = waiting();
        while proc.kept.lock().unwrap().is_empty() {
            sleep(Duration::from_millis(5)).await;
        }
        let limit = Duration::from_secs(30);
        timeout(limit / 3, proc.finish(limit, true, &mut signals))
            .await
            .expect("waits for the flows");
        assert_eq!(proc.wait().await.unwrap().code(), Some(0));
    }
}
