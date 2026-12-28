use super::{Kernel, Reporter, Status, forward_lines};
use crate::{
    Failure,
    args::SuperviseArgs,
    block::Keeper,
    signals::{Sig, Signals, reload_self, request_reload, request_stop, stop_self},
};
use rivulet_windows::{
    process::{Job, Process},
    service::{self, Control},
};
use std::{
    collections::VecDeque,
    ffi::OsString,
    path::Path,
    process::{ExitStatus, Stdio},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::BufReader,
    process::{Child, Command},
    time::timeout,
};
use tracing::{info, warn};

pub(super) const RETRY: &str = "`sc control rivulet paramchange` tries again";

/// `CREATE_NO_WINDOW`: also keeps the console's Ctrl+C from the kernel,
/// which the supervisor stops itself.
const NO_WINDOW: u32 = 0x0800_0000;

/// Runs the supervisor, for the service manager if that started it.
pub(super) fn serve(run: impl FnOnce() -> Result<(), Failure>) -> Result<(), Failure> {
    service::connect(|control| match control {
        Control::Stop => stop_self(),
        Control::Reload => reload_self(),
    })
    .map_err(|e| Failure::new(format!("cannot answer the service manager: {e}")))?;
    let result = run();
    service::stopped(result.is_err());
    result
}

/// Requests are taken from now on.
pub(super) fn ready() {
    service::ready();
}

pub(super) fn adopted(_: &SuperviseArgs) -> Result<(Option<Proc>, Vec<Proc>), Failure> {
    Ok((None, Vec::new()))
}

/// Ends the kernel a supervisor that died left behind. It stops by itself,
/// but may take its time for open flows, and until then it holds the change
/// journal: a kernel started meanwhile would run without capturing anything.
pub(super) fn end_orphan(before: &Status, exe: &Path) {
    let Some(pid) = before.kernel_pid else {
        return;
    };
    let Ok(process) = Process::open_to_end(pid) else {
        return;
    };
    // The number may name another process by now, which started later.
    let ours = process
        .path()
        .is_ok_and(|path| path.as_os_str().eq_ignore_ascii_case(exe))
        && process
            .started_ms()
            .is_ok_and(|started| started <= before.since_ms);
    if !ours {
        return;
    }
    info!("supervisor: ending kernel {pid}, which a previous supervisor left");
    if let Err(e) = process.end(Duration::from_secs(5)) {
        warn!("supervisor: cannot end kernel {pid}: {e}");
    }
}

pub(super) type Stream = tokio::net::windows::named_pipe::NamedPipeServer;
use crate::upgrade::windows::{Listener, pipe, service_pid};
use std::os::windows::io::AsHandle;

pub(super) fn authorized(stream: &Stream, reporter: &Reporter) -> bool {
    rivulet_windows::user::pipe_client(stream.as_handle())
        .is_ok_and(|pid| Some(pid) == reporter.status.kernel_pid)
}

pub(super) struct Rendezvous(Listener);
impl Rendezvous {
    pub fn new(_: &Path) -> Option<Self> {
        let pid = std::process::id();
        if service_pid() != Some(pid) {
            return None;
        }
        Listener::new(&pipe("supervisor", pid))
            .map(Self)
            .inspect_err(|e| warn!("cannot open upgrade pipe: {e}"))
            .ok()
    }
    pub async fn accept(&self) -> std::io::Result<Stream> {
        self.0.accept().await
    }
}

/// The supervisor never receives packets. Each private pipe is a lease on
/// a creating Wintun handle or on the process-owned journal lock.
pub(super) fn own_network(state: &Path) -> Result<Option<tokio::task::JoinHandle<()>>, Failure> {
    let pid = std::process::id();
    if service_pid() != Some(pid) {
        return Ok(None);
    }
    let listener = Listener::new(&pipe("owner", pid))
        .map_err(|e| Failure::new(format!("cannot serve adapter leases: {e}")))?;
    let state = state.to_owned();
    let owner = Arc::new(Mutex::new(rivulet_tun::WindowsOwner::default()));
    Ok(Some(tokio::spawn(async move {
        loop {
            let Ok(mut stream) = listener.accept().await else {
                continue;
            };
            let owner = owner.clone();
            let state = state.clone();
            tokio::spawn(async move {
                use tokio::io::{AsyncReadExt, AsyncWriteExt};
                let Ok(len) = stream.read_u32().await else {
                    return;
                };
                if len > 8192 {
                    return;
                }
                let mut body = vec![0; len as usize];
                if stream.read_exact(&mut body).await.is_err() {
                    return;
                }
                let Ok(request) = serde_json::from_slice(&body) else {
                    return;
                };
                let lease = tokio::task::spawn_blocking(move || {
                    owner.lock().unwrap().retain(&state, request)
                })
                .await;
                match lease {
                    Ok(Ok(lease)) => {
                        if stream.write_u8(0).await.is_ok() {
                            let _ = stream.read_u8().await;
                        }
                        drop(lease);
                    }
                    Ok(Err(e)) => {
                        let _ = stream.write_u8(1).await;
                        let _ = stream.write_all(e.to_string().as_bytes()).await;
                    }
                    Err(e) => warn!("cannot retain an adapter: {e}"),
                }
            });
        }
    })))
}

/// The kernel this supervisor started.
pub(super) struct Proc {
    pub pid: u32,
    child: Child,
    _job: Job,
    /// Its last lines of standard error.
    pub kept: Arc<Mutex<VecDeque<String>>>,
}

impl Proc {
    pub fn spawn(exe: &Path, args: Vec<OsString>, _: &Keeper) -> std::io::Result<Self> {
        let mut child = Command::new(exe)
            .args(args)
            .env_remove("RIVULET_LOG_LEVEL")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .creation_flags(NO_WINDOW)
            .kill_on_drop(true)
            .spawn()?;
        let pid = child.id().ok_or(std::io::ErrorKind::NotFound)?;
        let job = Job::supervise(pid)?;
        let kept = Arc::new(Mutex::new(VecDeque::new()));
        if let Some(pipe) = child.stderr.take() {
            forward_lines(BufReader::new(pipe), kept.clone());
        }
        Ok(Self {
            pid,
            _job: job,
            child,
            kept,
        })
    }

    pub(super) fn reload(&self) {
        if let Err(e) = request_reload(self.pid) {
            warn!("supervisor: cannot ask the kernel to reload: {e}");
        }
    }
    pub(super) async fn abandon(&mut self) {
        self.kill();
        let _ = self.wait().await;
    }

    pub async fn wait(&mut self) -> std::io::Result<ExitStatus> {
        self.child.wait().await
    }

    /// Ends it at once.
    pub fn kill(&mut self) {
        let _ = self.child.start_kill();
    }

    /// [`Self::stop`]: nothing cuts it short here.
    pub async fn finish(&mut self, limit: Duration, _for_good: bool, _signals: &mut Signals) {
        self.stop(limit).await;
    }

    /// Asks it to stop and waits up to `limit`, then kills it.
    pub async fn stop(&mut self, limit: Duration) {
        // One that just started does not listen yet.
        let limit = if request_stop(self.pid).is_ok() {
            limit
        } else {
            Duration::ZERO
        };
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
}

/// Waits while no kernel runs, at most for `limit`; the signal that ended
/// the wait.
pub(super) async fn idle(
    limit: Option<Duration>,
    _: Option<&Rendezvous>,
    _: &Kernel,
    signals: &mut Signals,
    _: &Reporter,
) -> Option<Sig> {
    match limit {
        Some(limit) => timeout(limit, signals.next()).await.ok(),
        None => Some(signals.next().await),
    }
}
