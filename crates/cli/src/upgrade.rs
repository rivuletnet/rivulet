//! Upgrades without a network change: `daemon.upgrade` starts the new
//! executable, which takes over from this process through a local socket or private Windows pipe.
//!
//! The conversation, after the new process connects:
//!
//! 1. new → old `hello` with its handover version ([`upgrade::VERSION`]);
//!    a different version is `refused`, and the upgrade fails.
//! 2. old → new `offer`: the engine's descriptors
//!    ([`Handover::offer`](rivulet_engine::upgrade::Handover::offer)), the
//!    control socket and the control HTTP port. The old process holds every
//!    change meanwhile. The new process starts its engine from them without
//!    admitting anything, then says `ready` (or `failed`).
//! 3. old → new `commit`: the old process stopped admitting and describes
//!    its system changes and runtime state; the new one adopts them, starts
//!    admitting and serving the control socket, and says `committed`.
//! 4. The old process answers the `daemon.upgrade` call, stops its control
//!    servers (leaving the socket file to the new process) and finishes its
//!    flows, telling the new one which TUN flows it still has (`flows`) and
//!    the traffic they move (`traffic`), up to the drain timeout; then
//!    `done`, and it exits without undoing any system change.
//!
//! Until `committed` arrives the old process can go back: anything that
//! goes wrong (the new process exits, is late or refuses) leaves it as it
//! was, and the new one is stopped.
//!
//! Under `rivulet supervise` the supervisor starts the new process, so it
//! keeps watching it ([`SupervisorRequest`]).
#[cfg(windows)]
pub(crate) mod windows;
use crate::relaunch::Relaunch;
use rivulet_control::{
    ErrorCode, Lifecycle, Reason, RpcError, Server, ServerOptions,
    types::{UpdateRequest, UpdateResult, UpgradeRequest, UpgradeResult},
};
use rivulet_core::fd::OwnedFd;
use rivulet_engine::{
    Engine,
    upgrade::{
        self, Channel, Drain, EngineCommit, EngineOffer, FdRef, Inheritance, OldFlow, Parcel,
        Traffic,
    },
};
use serde::{Deserialize, Serialize};
use std::{
    net::SocketAddr,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    sync::{mpsc, oneshot},
    time::{Instant, sleep_until, timeout},
};
#[cfg(windows)]
use windows::Rendezvous;
#[cfg(unix)]
use {
    std::os::unix::fs::MetadataExt,
    tokio::net::{UnixListener, UnixStream},
};

/// Seconds the old process finishes its flows by default.
pub(crate) const DRAIN_TIMEOUT: u64 = 600;
/// Seconds the new process has to be ready by default.
pub(crate) const READY_TIMEOUT: u64 = 60;
/// Longest the old process waits for the new one to take over once it
/// stopped admitting.
const COMMIT_TIMEOUT: Duration = Duration::from_secs(30);
/// How often the old process reports its draining flows.
const REPORT_INTERVAL: Duration = Duration::from_millis(500);
/// How long the kernel keeps the supervisor waiting after asking for a
/// restart, for its answer to `daemon.update` to go out.
const RESTART_GRACE: Duration = Duration::from_millis(500);
/// The supervisor's socket in the runtime directory.
#[cfg(unix)]
pub(crate) const SUPERVISOR_SOCKET: &str = "supervisor.sock";
/// For tests: the handover version the new process claims.
const TEST_VERSION_ENV: &str = "RIVULET_TEST_HANDOVER_VERSION";

/// libmalloc reads its settings before main. An old supervisor or a
/// standalone kernel may start its successor without them. Remove this
/// bridge once handover from such builds is no longer supported. No
/// descriptors are transferred until we connect to the --takeover path.
/// exec preserves the PID the previous kernel expects. A failed or unsafe
/// exec just leaves us using the system defaults.
#[cfg(target_os = "macos")]
pub(crate) fn prepare_allocator() {
    use std::os::unix::process::CommandExt;

    // The PID guard also covers a loader that strips Malloc* variables.
    const ATTEMPT: &str = "RIVULET_MALLOC_EXEC_PID";
    let pid = std::process::id().to_string();
    if std::env::var_os("MallocSpaceEfficient").is_some()
        || std::env::var(ATTEMPT).is_ok_and(|value| value == pid)
    {
        return;
    }
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    // Do not re-open a program another user could replace. A sticky
    // directory protects its already ownership-checked child.
    let uid = rustix::process::geteuid().as_raw();
    if !exe.is_absolute()
        || !exe.ancestors().all(|path| {
            path.symlink_metadata().is_ok_and(|meta| {
                (meta.uid() == 0 || meta.uid() == uid)
                    && !meta.is_symlink()
                    && (meta.mode() & 0o022 == 0 || (meta.is_dir() && meta.mode() & 0o1000 != 0))
            })
        })
    {
        return;
    }
    let _ = std::process::Command::new(exe)
        .args(std::env::args_os().skip(1))
        .env("MallocSpaceEfficient", "1")
        .env(ATTEMPT, pid)
        .exec();
}

/// What the two processes say to each other.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(crate) enum Message {
    Hello {
        version: u32,
        build: String,
        pid: u32,
    },
    Refused {
        reason: String,
    },
    Offer {
        build: String,
        pid: u32,
        engine: Box<EngineOffer>,
        #[cfg(unix)]
        control: FdRef,
        #[serde(default)]
        http: Option<(SocketAddr, FdRef)>,
    },
    Failed {
        reason: String,
    },
    Ready,
    Commit {
        engine: Box<EngineCommit>,
    },
    #[cfg(windows)]
    SessionsReady,
    #[cfg(windows)]
    SessionsReleased,
    Committed,
    Flows {
        flows: Vec<OldFlow>,
    },
    Traffic {
        traffic: Traffic,
    },
    Done,
}

/// Requests of a supervised kernel to its supervisor, one JSON line each.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SupervisorRequest {
    /// Start `binary` to take over through `takeover`.
    Spawn { binary: PathBuf, takeover: PathBuf },
    /// The new kernel took over: it is the one to watch now.
    Committed,
    /// The upgrade failed: stop the new kernel.
    Abandon,
    /// Stop the kernel, restore the network and start over from `binary`'s
    /// supervisor (`daemon.update` when the kernels cannot hand over).
    Restart { binary: PathBuf },
    /// Lift the rules of `tun.block_when_down` (`rivulet cleanup`).
    Unblock,
}

/// The supervisor's answers.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SupervisorReply {
    Spawned(u32),
    Failed(String),
    /// The new kernel exited before the upgrade completed.
    Exited(String),
    /// The supervisor restarts once the asking kernel closes the connection.
    Restarting,
    /// Traffic is not refused any more.
    Unblocked,
}

/// What the daemon shares with a running upgrade.
pub(crate) struct Site {
    /// The executable the daemon started from.
    pub exe: PathBuf,
    pub relaunch: Relaunch,
    pub supervisor: Option<u32>,
    /// A duplicate of the control socket.
    #[cfg(unix)]
    pub control: Arc<Mutex<OwnedFd>>,
    /// Set to leave the control socket's file to the new process (or,
    /// while taking over, to the old one).
    pub control_keep: Arc<AtomicBool>,
    /// The control HTTP port's address and a handle on its socket.
    pub http: Arc<Mutex<Option<crate::remote::HttpHandle>>>,
    pub build: String,
    /// Tells the daemon it handed over.
    pub retired: mpsc::UnboundedSender<Retired>,
    busy: AtomicBool,
    #[cfg(target_os = "linux")]
    pub restart_direct: tokio::sync::Notify,
}

/// A handed-over daemon: finish the flows, then exit.
pub(crate) struct Retired {
    pub drain: Drain,
    pub deadline: Instant,
    /// Stops the reports to the new process (after a last one and `done`).
    pub stop_reports: oneshot::Sender<()>,
    pub reports: tokio::task::JoinHandle<()>,
}

impl Site {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        exe: PathBuf,
        relaunch: Relaunch,
        supervisor: Option<u32>,
        server: &Server,
        http: Arc<Mutex<Option<crate::remote::HttpHandle>>>,
        build: String,
        retired: mpsc::UnboundedSender<Retired>,
    ) -> Self {
        #[cfg(windows)]
        let _ = server;
        Self {
            exe,
            relaunch,
            supervisor,
            #[cfg(unix)]
            control: server.handover(),
            #[cfg(unix)]
            control_keep: server.keep_path(),
            #[cfg(windows)]
            control_keep: Arc::default(),
            http,
            build,
            retired,
            busy: AtomicBool::new(false),
            #[cfg(target_os = "linux")]
            restart_direct: tokio::sync::Notify::new(),
        }
    }

    /// Has `engine` call this for `daemon.upgrade` and, where it can be
    /// done, `daemon.update`.
    pub fn install(self: &Arc<Self>, engine: &Engine) {
        #[cfg(windows)]
        if self.supervisor.is_none()
            || self.supervisor != windows::service_pid()
            || windows::checked_binary(&self.exe).is_err()
        {
            return;
        }
        engine.set_upgrade_hook(self.hook());
        if let Some(hook) = self.update_hook() {
            engine.set_update_hook(hook);
        }
    }

    /// The control socket is this process's to remove from now on.
    pub fn owns_control(&self) {
        self.control_keep.store(false, Ordering::SeqCst);
    }

    /// The hook the engine calls for `daemon.upgrade`.
    fn hook(self: &Arc<Self>) -> rivulet_engine::UpgradeHook {
        let site = Arc::downgrade(self);
        Arc::new(move |engine, request| {
            let site = site.clone();
            Box::pin(async move {
                let Some(site) = site.upgrade() else {
                    return Err(
                        RpcError::new(ErrorCode::Unsupported, "the daemon is stopping")
                            .with_reason(Reason::service_upgrade_unsupported()),
                    );
                };
                // Run apart from the control connection: closing it must
                // not cut an upgrade in half.
                let task = tokio::spawn(async move { site.upgrade(engine, request).await });
                match task.await {
                    Ok(result) => result,
                    Err(e) => Err(upgrade_failure("task", format!("the upgrade failed: {e}"))),
                }
            })
        })
    }

    /// The hook the engine calls for `daemon.update`, where the daemon can
    /// install a new program: a local signed release on Linux, the trusted
    /// app bundle of a supervised macOS service, or on Windows the protected
    /// service directory.
    fn update_hook(self: &Arc<Self>) -> Option<rivulet_engine::UpdateHook> {
        #[cfg(target_os = "macos")]
        let installable = self.supervisor.is_some()
            && self.exe == Path::new(crate::service::PROGRAM)
            && (crate::codesign::Signatures::own_team(&crate::codesign::System).is_some()
                || Engine::has_update_source());
        #[cfg(all(unix, not(target_os = "macos")))]
        let installable = cfg!(target_os = "linux") && Engine::has_update_source();
        #[cfg(windows)]
        let installable = true;
        if !installable {
            return None;
        }
        let site = Arc::downgrade(self);
        Some(Arc::new(move |engine, request| {
            let site = site.clone();
            Box::pin(async move {
                let Some(site) = site.upgrade() else {
                    return Err(
                        RpcError::new(ErrorCode::Unsupported, "the daemon is stopping")
                            .with_reason(Reason::service_update_unsupported()),
                    );
                };
                let task = tokio::spawn(async move { site.update(engine, request).await });
                match task.await {
                    Ok(result) => result,
                    Err(e) => Err(upgrade_failure("task", format!("the update failed: {e}"))),
                }
            })
        }))
    }

    /// Installs `request.binary` as the service's program, then hands over
    /// to it, or has the supervisor restart on it.
    async fn update(
        &self,
        engine: Engine,
        request: UpdateRequest,
    ) -> Result<UpdateResult, RpcError> {
        // Do not replace the executable before discovering that another
        // handover still owns the previous-process channel.
        if (cfg!(target_os = "linux") || !request.restart) && engine.following_previous() {
            return Err(draining());
        }
        if self.busy.swap(true, Ordering::SeqCst) {
            return Err(
                RpcError::new(ErrorCode::Internal, "an upgrade is already in progress")
                    .with_reason(Reason::service_upgrade_busy()),
            );
        }
        let result = self.replace(engine, request).await;
        if !result
            .as_ref()
            .is_ok_and(|r| r.restart || r.upgrade.is_some())
        {
            self.busy.store(false, Ordering::SeqCst);
        }
        result
    }

    #[cfg(target_os = "linux")]
    async fn replace_linux(
        &self,
        engine: Engine,
        request: UpdateRequest,
    ) -> Result<UpdateResult, RpcError> {
        let dir = self.relaunch.paths.state_dir.clone();
        let exe = self.exe.clone();
        let change = tokio::task::spawn_blocking(move || {
            crate::update_linux::install(&dir, &exe, &request.binary)
        })
        .await
        .map_err(|e| upgrade_failure("install", e.to_string()))?
        .map_err(|e| upgrade_failure("install", crate::update_linux::explain(e)))?;
        let mut result = UpdateResult {
            installed: self.exe.display().to_string(),
            ..Default::default()
        };
        let upgrade = UpgradeRequest {
            binary: None,
            drain_timeout_s: request.drain_timeout_s,
            ready_timeout_s: request.ready_timeout_s,
        };
        match self.run(&engine, upgrade).await {
            Ok(done) => result.upgrade = Some(done),
            Err(e)
                if e.reason_code
                    == Some(rivulet_control::ReasonCode::ServiceHandoverIncompatible) =>
            {
                if request.restart {
                    if self.supervisor.is_some() {
                        self.restart(&self.exe)
                            .await
                            .map_err(|e| upgrade_failure("restart", e))?;
                    } else {
                        self.restart_direct.notify_one();
                    }
                    result.restart = true;
                }
            }
            Err(e) => return Err(e),
        }
        change.commit();
        Ok(result)
    }

    async fn replace(
        &self,
        engine: Engine,
        request: UpdateRequest,
    ) -> Result<UpdateResult, RpcError> {
        #[cfg(target_os = "linux")]
        if Engine::has_update_source() {
            return self.replace_linux(engine, request).await;
        }
        let source = PathBuf::from(&request.binary);
        // A previous --binary handover may be running a sibling. Install
        // to the SCM entry point even when that sibling is still serving.
        #[cfg(windows)]
        let target = self.exe.with_file_name("rivulet.exe");
        #[cfg(unix)]
        let target = self.exe.clone();
        #[cfg(windows)]
        let _lock = crate::update_windows::lock_program(&self.relaunch.paths.state_dir)
            .map_err(|e| upgrade_failure("lock", e.to_string()))?;
        #[cfg(windows)]
        let previous = tokio::task::spawn_blocking({
            let target = target.clone();
            move || windows::Previous::install(&source, &target)
        })
        .await
        .map_err(|e| upgrade_failure("install", e.to_string()))??;
        #[cfg(unix)]
        let previous = {
            let target = target.clone();
            let engine = engine.clone();
            tokio::task::spawn_blocking(move || {
                trusted_service(&target).map_err(permission_denied)?;
                let seal = engine.kernel_seal().ok();
                let previous = Previous::save(&target)
                    .map_err(|e| upgrade_failure("backup", e.to_string()))?;
                install(&source, &target, &crate::codesign::System, seal.as_ref())?;
                // An app from before it had one goes without.
                let beside = |file: &Path| file.with_file_name(crate::service::LOGIN_ITEM);
                if crate::codesign::Signatures::own_team(&crate::codesign::System).is_some()
                    && beside(&source).is_file()
                    && let Err(e) = put(
                        &beside(&source),
                        &beside(&target),
                        &crate::codesign::System,
                        None,
                    )
                {
                    tracing::warn!("{}", e.message);
                }
                Ok::<_, RpcError>(previous)
            })
            .await
            .map_err(|e| upgrade_failure("install", format!("the copy failed: {e}")))??
        };
        let installed = target.display().to_string();
        if !request.restart {
            let upgrade = UpgradeRequest {
                binary: Some(installed.clone()),
                drain_timeout_s: request.drain_timeout_s,
                ready_timeout_s: request.ready_timeout_s,
            };
            match self.run(&engine, upgrade).await {
                Ok(result) => {
                    previous.commit();
                    return Ok(UpdateResult {
                        installed,
                        upgrade: Some(result),
                        restart: false,
                    });
                }
                Err(error)
                    if error.reason_code
                        == Some(rivulet_control::ReasonCode::ServiceHandoverIncompatible) =>
                {
                    engine.lifecycle(rivulet_control::Lifecycle::UpdateRestarting {
                        error: error.message.clone(),
                    });
                }
                Err(error) => return Err(error),
            }
        }
        if let Err(message) = self.restart(&target).await {
            return Err(upgrade_failure("restart", message));
        }
        previous.commit();
        Ok(UpdateResult {
            installed,
            upgrade: None,
            restart: true,
        })
    }

    /// Asks the supervisor to restart on `binary`. It does once this
    /// process closes the connection, a moment after answering.
    async fn restart(&self, binary: &Path) -> Result<(), String> {
        #[cfg(unix)]
        let path = self.relaunch.paths.runtime_dir.join(SUPERVISOR_SOCKET);
        #[cfg(unix)]
        let stream = UnixStream::connect(&path)
            .await
            .map_err(|e| format!("cannot reach the supervisor at {}: {e}", path.display()))?;
        #[cfg(unix)]
        let (read, mut write) = stream.into_split();
        #[cfg(windows)]
        let (read, mut write) = tokio::io::split(windows::supervisor().map_err(|e| e.to_string())?);
        let request = SupervisorRequest::Restart {
            binary: binary.to_owned(),
        };
        send_line(&mut write, &request)
            .await
            .map_err(|e| format!("cannot ask the supervisor: {e}"))?;
        let mut lines = BufReader::new(read).lines();
        match read_line::<SupervisorReply>(&mut lines).await {
            Some(SupervisorReply::Restarting) => {
                // Hold the connection while the answer goes out.
                tokio::spawn(async move {
                    tokio::time::sleep(RESTART_GRACE).await;
                    drop((lines, write));
                });
                Ok(())
            }
            Some(SupervisorReply::Failed(reason)) => Err(reason),
            Some(other) => Err(format!("unexpected answer from the supervisor: {other:?}")),
            None => Err("the supervisor did not answer".into()),
        }
    }

    async fn upgrade(
        &self,
        engine: Engine,
        request: UpgradeRequest,
    ) -> Result<UpgradeResult, RpcError> {
        if engine.following_previous() {
            return Err(draining());
        }
        if self.busy.swap(true, Ordering::SeqCst) {
            return Err(
                RpcError::new(ErrorCode::Internal, "an upgrade is already in progress")
                    .with_reason(Reason::service_upgrade_busy()),
            );
        }
        let result = self.run(&engine, request).await;
        match &result {
            Ok(_) => {}
            Err(error) => {
                self.busy.store(false, Ordering::SeqCst);
                engine.lifecycle(Lifecycle::UpgradeFailed {
                    error: error.message.clone(),
                });
            }
        }
        result
    }

    async fn run(
        &self,
        engine: &Engine,
        request: UpgradeRequest,
    ) -> Result<UpgradeResult, RpcError> {
        let started = Instant::now();
        #[cfg(windows)]
        let binary = windows::checked_binary(
            request
                .binary
                .as_deref()
                .map(Path::new)
                .unwrap_or(&self.exe),
        )?;
        #[cfg(unix)]
        let binary = {
            let service_path = (cfg!(target_os = "macos")
                && self.supervisor.is_some()
                && self.exe == Path::new(crate::service::PROGRAM))
            .then_some(self.exe.as_path());
            if let Some(target) = service_path {
                trusted_service(target).map_err(permission_denied)?;
            }
            match &request.binary {
                Some(path) => checked_binary(Path::new(path), service_path)?,
                None => self.exe.clone(),
            }
        };
        let ready_timeout = Duration::from_secs(
            request
                .ready_timeout_s
                .unwrap_or(READY_TIMEOUT)
                .clamp(1, 3600),
        );
        let drain_timeout = request
            .drain_timeout_s
            .unwrap_or(DRAIN_TIMEOUT)
            .min(7 * 24 * 3600);
        engine.lifecycle(Lifecycle::UpgradeStarting {
            binary: binary.display().to_string(),
        });
        let place = Rendezvous::bind(&self.relaunch.paths.runtime_dir)
            .map_err(|message| upgrade_failure("launch", message))?;
        let mut spawned = self
            .spawn(&binary, &place.path)
            .await
            .map_err(|message| upgrade_failure("launch", message))?;
        engine.lifecycle(Lifecycle::UpgradeSpawned { pid: spawned.pid() });
        let deadline = Instant::now() + ready_timeout;
        let outcome = self.converse(engine, place, &mut spawned, deadline).await;
        let (drain, channel, new_pid, new_build) = match outcome {
            Ok(done) => done,
            Err(message) => {
                spawned.abandon().await;
                return Err(message);
            }
        };
        spawned.committed().await;
        let draining = engine.draining_flow_count() as u64;
        let tun_flows = drain.tun_flows();
        let tun_count = tun_flows.len() as u64;
        let elapsed_ms = started.elapsed().as_millis() as u64;
        engine.lifecycle(Lifecycle::UpgradeTookOver {
            pid: new_pid,
            build: new_build.clone(),
            elapsed_ms,
            draining,
            tun: tun_count,
            drain_timeout_s: drain_timeout,
        });
        self.control_keep.store(true, Ordering::SeqCst);
        let (stop_reports, stopped) = oneshot::channel();
        let reports = tokio::spawn(report(drain.clone(), channel, tun_flows, stopped));
        let _ = self.retired.send(Retired {
            drain,
            deadline: Instant::now() + Duration::from_secs(drain_timeout),
            stop_reports,
            reports,
        });
        Ok(UpgradeResult {
            old_pid: std::process::id(),
            new_pid,
            old_build: self.build.clone(),
            new_build,
            elapsed_ms,
            draining_flows: draining,
            tun_flows: tun_count,
            drain_timeout_s: drain_timeout,
        })
    }

    /// Everything from the new process connecting to its `committed`.
    async fn converse(
        &self,
        engine: &Engine,
        place: Rendezvous,
        spawned: &mut Spawned,
        deadline: Instant,
    ) -> Result<(Drain, Channel, u32, String), RpcError> {
        let failed = |message| upgrade_failure("handover", message);
        #[cfg(windows)]
        let channel = {
            use std::os::windows::io::AsHandle;
            tokio::select! {
                result = place.listener.connect() => result.map_err(|e| failed(e.to_string()))?,
                reason = spawned.exited() => {
                    return Err(failed(format!("the new process exited before connecting: {reason}")));
                }
                () = sleep_until(deadline) => {
                    return Err(failed("the new process did not connect in time".into()));
                }
            }
            if rivulet_windows::user::pipe_client(place.listener.as_handle()).ok()
                != Some(spawned.pid())
            {
                return Err(permission_denied("unexpected handover process"));
            }
            Channel::new(place.listener, spawned.pid())
        };
        #[cfg(unix)]
        let channel = {
            let stream = tokio::select! {
                accepted = place.listener.accept() => accepted
                    .map_err(|e| failed(format!("cannot accept the new process: {e}")))?.0,
                reason = spawned.exited() => {
                    return Err(failed(format!("the new process exited before connecting: {reason}")));
                }
                () = sleep_until(deadline) => {
                    return Err(failed(format!(
                        "the new process did not connect within {} s",
                        deadline.saturating_duration_since(Instant::now()).as_secs()
                    )));
                }
            };
            let me = rustix::process::geteuid().as_raw();
            let peer = match stream.peer_cred() {
                Ok(cred) if cred.uid() == me => cred.pid().and_then(|pid| u32::try_from(pid).ok()),
                _ => {
                    return Err(permission_denied(
                        "the process that connected runs as another user",
                    ));
                }
            };
            {
                use std::os::fd::AsFd;
                crate::codesign::may_take_over(
                    stream.as_fd(),
                    &crate::codesign::System,
                    peer,
                    spawned.pid(),
                )
                .map_err(permission_denied)?;
            }
            Channel::new(stream)
        };
        let (new_pid, new_build) = match expect(&channel, spawned, deadline)
            .await
            .map_err(failed)?
        {
            Message::Hello {
                version,
                build,
                pid,
            } => {
                if version != upgrade::VERSION {
                    let reason = format!(
                        "the new executable ({build}) uses handover version {version}, this one \
                         ({}) version {}: they cannot hand over to each other; restart instead",
                        self.build,
                        upgrade::VERSION
                    );
                    let _ = channel
                        .send(
                            &Message::Refused {
                                reason: reason.clone(),
                            },
                            Parcel::new(),
                        )
                        .await;
                    return Err(RpcError::new(ErrorCode::Internal, reason).with_reason(
                        Reason::service_handover_incompatible(
                            self.build.clone(),
                            build,
                            upgrade::VERSION,
                            version,
                        ),
                    ));
                }
                (pid, build)
            }
            other => {
                return Err(failed(format!(
                    "unexpected message from the new process: {other:?}"
                )));
            }
        };
        let mut handover = engine
            .begin_handover()
            .await
            .map_err(|e| failed(e.to_string()))?;
        let mut parcel = Parcel::new();
        let offer = handover
            .offer(&mut parcel)
            .map_err(|e| failed(format!("cannot describe what to hand over: {e}")))?;
        #[cfg(unix)]
        let control = parcel.push(
            self.control
                .lock()
                .unwrap()
                .try_clone()
                .map_err(|e| failed(format!("cannot duplicate the control socket: {e}")))?,
        );
        let http = {
            let http = self.http.lock().unwrap();
            match http
                .as_ref()
                .and_then(|(listen, socket)| Some((*listen, socket.upgrade()?)))
            {
                Some((listen, socket)) => Some((
                    listen,
                    parcel.push(OwnedFd::from(
                        socket
                            .duplicate()
                            .map_err(|e| failed(format!("cannot duplicate the HTTP port: {e}")))?
                            .ok_or_else(|| failed("HTTP port is being rebound".into()))?,
                    )),
                )),
                None => None,
            }
        };
        channel
            .send(
                &Message::Offer {
                    build: self.build.clone(),
                    pid: std::process::id(),
                    engine: Box::new(offer),
                    #[cfg(unix)]
                    control,
                    http,
                },
                parcel,
            )
            .await
            .map_err(|e| failed(format!("cannot send to the new process: {e}")))?;
        match expect(&channel, spawned, deadline).await.map_err(failed)? {
            Message::Ready => {}
            Message::Failed { reason } => {
                return Err(failed(format!("the new process could not start: {reason}")));
            }
            other => {
                return Err(failed(format!(
                    "unexpected message from the new process: {other:?}"
                )));
            }
        }
        let mut parcel = Parcel::new();
        let commit = handover.commit(&mut parcel).map_err(failed)?;
        channel
            .send(
                &Message::Commit {
                    engine: Box::new(commit),
                },
                parcel,
            )
            .await
            .map_err(|e| failed(format!("cannot send to the new process: {e}")))?;
        let deadline = Instant::now() + COMMIT_TIMEOUT;
        #[cfg(windows)]
        let process = rivulet_windows::process::Process::open_to_end(spawned.pid())
            .map_err(|e| failed(e.to_string()))?;
        let confirm = async {
            #[cfg(windows)]
            match expect(&channel, spawned, deadline).await.map_err(failed)? {
                Message::SessionsReady => {
                    handover.release_sessions().map_err(failed)?;
                    channel
                        .send(&Message::SessionsReleased, Parcel::new())
                        .await
                        .map_err(|e| failed(e.to_string()))?;
                }
                Message::Failed { reason } => return Err(failed(reason)),
                other => return Err(failed(format!("unexpected handover message: {other:?}"))),
            }
            match expect(&channel, spawned, deadline).await.map_err(failed)? {
                Message::Committed => {}
                Message::Failed { reason } => {
                    return Err(failed(format!(
                        "the new process could not take over: {reason}"
                    )));
                }
                other => {
                    return Err(failed(format!(
                        "unexpected message from the new process: {other:?}"
                    )));
                }
            }
            Ok(())
        }
        .await;
        // A hung successor may still have the exclusive Wintun session.
        // End that process before Handover::drop tries to reacquire it.
        #[cfg(windows)]
        if confirm.is_err() {
            let _ = process.end(Duration::from_secs(5));
        }
        confirm?;
        Ok((handover.finish(), channel, new_pid, new_build))
    }

    async fn spawn(&self, binary: &Path, takeover: &Path) -> Result<Spawned, String> {
        match self.supervisor {
            Some(_) => {
                #[cfg(unix)]
                let path = self.relaunch.paths.runtime_dir.join(SUPERVISOR_SOCKET);
                #[cfg(unix)]
                let stream = UnixStream::connect(&path).await.map_err(|e| {
                    format!("cannot reach the supervisor at {}: {e}", path.display())
                })?;
                #[cfg(unix)]
                let (read, mut write) = stream.into_split();
                #[cfg(windows)]
                let (read, mut write) =
                    tokio::io::split(windows::supervisor().map_err(|e| e.to_string())?);
                let request = SupervisorRequest::Spawn {
                    binary: binary.to_owned(),
                    takeover: takeover.to_owned(),
                };
                send_line(&mut write, &request)
                    .await
                    .map_err(|e| format!("cannot ask the supervisor: {e}"))?;
                let mut lines = BufReader::new(read).lines();
                match read_line::<SupervisorReply>(&mut lines).await {
                    Some(SupervisorReply::Spawned(pid)) => {
                        Ok(Spawned::Supervised { pid, lines, write })
                    }
                    Some(SupervisorReply::Failed(reason) | SupervisorReply::Exited(reason)) => Err(
                        format!("the supervisor cannot start {}: {reason}", binary.display()),
                    ),
                    Some(SupervisorReply::Restarting | SupervisorReply::Unblocked) => {
                        Err("the supervisor answered something else".into())
                    }
                    None => Err("the supervisor did not answer".into()),
                }
            }
            None => {
                let child = crate::relaunch::kernel_command(binary)
                    .args(self.relaunch.run_args(None, Some(takeover)))
                    .stdin(Stdio::null())
                    .spawn()
                    .map_err(|e| format!("cannot start {}: {e}", binary.display()))?;
                Ok(Spawned::Child(child))
            }
        }
    }
}

fn draining() -> RpcError {
    RpcError::new(
        ErrorCode::Internal,
        "the previous process is still draining, retry after it exits",
    )
    .with_reason(Reason::service_upgrade_busy())
}

fn upgrade_failure(stage: &str, message: impl Into<String>) -> RpcError {
    RpcError::new(ErrorCode::Internal, message)
        .with_reason(Reason::service_upgrade_failed(stage.into()))
}

fn permission_denied(message: impl Into<String>) -> RpcError {
    RpcError::new(ErrorCode::Internal, message).with_reason(Reason::service_permission_denied())
}

/// Waits for the next message, the new process's exit or `deadline`.
async fn expect(
    channel: &Channel,
    spawned: &mut Spawned,
    deadline: Instant,
) -> Result<Message, String> {
    tokio::select! {
        received = channel.recv::<Message>() => match received {
            Ok((message, _)) => Ok(message),
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
                Err("the new process went away".into())
            }
            Err(e) => Err(format!("cannot read from the new process: {e}")),
        },
        reason = spawned.exited() => Err(format!("the new process exited: {reason}")),
        () = sleep_until(deadline) => Err("the new process was not ready in time".into()),
    }
}

/// Reports the draining flows and their traffic to the new process until
/// stopped, then says `done`.
async fn report(
    drain: Drain,
    channel: Channel,
    mut sent: Vec<OldFlow>,
    mut stop: oneshot::Receiver<()>,
) {
    let mut tick = tokio::time::interval(REPORT_INTERVAL);
    loop {
        tokio::select! {
            _ = tick.tick() => {}
            _ = &mut stop => break,
        }
        let flows = drain.tun_flows();
        if flows != sent {
            if channel
                .send(
                    &Message::Flows {
                        flows: flows.clone(),
                    },
                    Parcel::new(),
                )
                .await
                .is_err()
            {
                return;
            }
            sent = flows;
        }
        let traffic = drain.traffic();
        if channel
            .send(&Message::Traffic { traffic }, Parcel::new())
            .await
            .is_err()
        {
            return;
        }
    }
    let traffic = drain.traffic();
    let _ = channel
        .send(&Message::Traffic { traffic }, Parcel::new())
        .await;
    let _ = channel.send(&Message::Done, Parcel::new()).await;
}

/// The socket the new process connects to; removed when dropped.
#[cfg(unix)]
struct Rendezvous {
    path: PathBuf,
    listener: UnixListener,
}

#[cfg(unix)]
impl Rendezvous {
    fn bind(runtime_dir: &Path) -> Result<Self, String> {
        let path = runtime_dir.join(format!("upgrade-{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path)
            .map_err(|e| format!("cannot create {}: {e}", path.display()))?;
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
            .map_err(|e| format!("cannot restrict {}: {e}", path.display()))?;
        Ok(Self { path, listener })
    }
}

#[cfg(unix)]
impl Drop for Rendezvous {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// The new process, as started.
enum Spawned {
    /// Started by this process.
    Child(tokio::process::Child),
    /// Started by the supervisor, which reports its exit.
    Supervised {
        pid: u32,
        #[cfg(windows)]
        lines: tokio::io::Lines<
            BufReader<tokio::io::ReadHalf<tokio::net::windows::named_pipe::NamedPipeClient>>,
        >,
        #[cfg(windows)]
        write: tokio::io::WriteHalf<tokio::net::windows::named_pipe::NamedPipeClient>,
        #[cfg(unix)]
        lines: tokio::io::Lines<BufReader<tokio::net::unix::OwnedReadHalf>>,
        #[cfg(unix)]
        write: tokio::net::unix::OwnedWriteHalf,
    },
}

impl Spawned {
    fn pid(&self) -> u32 {
        match self {
            Self::Child(child) => child.id().unwrap_or_default(),
            Self::Supervised { pid, .. } => *pid,
        }
    }

    /// Resolves when the process exits, with why.
    async fn exited(&mut self) -> String {
        match self {
            Self::Child(child) => match child.wait().await {
                Ok(status) => explain(status),
                Err(e) => format!("cannot wait for it: {e}"),
            },
            Self::Supervised { lines, .. } => loop {
                match read_line::<SupervisorReply>(lines).await {
                    Some(SupervisorReply::Exited(reason)) => return reason,
                    Some(_) => {}
                    None => return "the supervisor went away".into(),
                }
            },
        }
    }

    /// The upgrade failed: the new process is stopped.
    async fn abandon(self) {
        match self {
            Self::Child(mut child) => {
                let _ = child.start_kill();
                let _ = timeout(Duration::from_secs(5), child.wait()).await;
            }
            Self::Supervised { mut write, .. } => {
                let _ = send_line(&mut write, &SupervisorRequest::Abandon).await;
            }
        }
    }

    /// The new process took over.
    async fn committed(self) {
        match self {
            // It outlives this process.
            Self::Child(child) => drop(child),
            Self::Supervised {
                mut write,
                #[cfg(windows)]
                mut lines,
                ..
            } => {
                let _ = send_line(&mut write, &SupervisorRequest::Committed).await;
                // On Windows the supervisor drops its pipe once the job
                // and the reported PID have changed. Do not exit before
                // that, even when this process has nothing to drain.
                #[cfg(windows)]
                let _ = timeout(Duration::from_secs(5), lines.next_line()).await;
            }
        }
    }
}

/// Explains an exit status, with a hint for the usual case of an
/// executable that knows no upgrades.
pub(crate) fn explain(status: std::process::ExitStatus) -> String {
    match status.code() {
        // clap's usage error: an older build without `--takeover`.
        Some(2) => format!(
            "{status}; it may be a build that cannot take over (one without `rivulet run --takeover`)"
        ),
        _ => status.to_string(),
    }
}

pub(crate) async fn send_line<T: Serialize>(
    write: &mut (impl AsyncWriteExt + Unpin),
    value: &T,
) -> std::io::Result<()> {
    let mut line = serde_json::to_vec(value).map_err(std::io::Error::other)?;
    line.push(b'\n');
    write.write_all(&line).await
}

pub(crate) async fn read_line<T: serde::de::DeserializeOwned>(
    lines: &mut tokio::io::Lines<impl tokio::io::AsyncBufRead + Unpin>,
) -> Option<T> {
    loop {
        let line = lines.next_line().await.ok()??;
        if let Ok(value) = serde_json::from_str(&line) {
            return Some(value);
        }
    }
}

/// An executable given explicitly must belong to root or to this
/// process's user and be writable by nobody else, like the directory it is
/// in: the daemon (often root) runs it. On macOS a kernel signed by a team
/// also runs an executable validly signed by the same team, such as the
/// one in the app bundle the user owns ([`crate::codesign`]).
#[cfg(unix)]
fn checked_binary(path: &Path, service: Option<&Path>) -> Result<PathBuf, RpcError> {
    let path = path
        .canonicalize()
        .map_err(|e| upgrade_failure("binary", format!("cannot find {}: {e}", path.display())))?;
    let meta = std::fs::metadata(&path)
        .map_err(|e| upgrade_failure("binary", format!("cannot read {}: {e}", path.display())))?;
    if !meta.is_file() {
        return Err(upgrade_failure(
            "binary",
            format!("{} is not a file", path.display()),
        ));
    }
    if meta.mode() & 0o111 == 0 {
        return Err(permission_denied(format!(
            "{} is not executable",
            path.display()
        )));
    }
    crate::codesign::may_run(&path, ownership(&path), service, &crate::codesign::System)
        .map_err(permission_denied)?;
    Ok(path)
}

// The digest authorizes only the copy under this fixed, root-controlled path.
// Check the whole path so nobody can exchange a parent during handover.
#[cfg(unix)]
fn trusted_service(target: &Path) -> Result<(), String> {
    for path in target.ancestors() {
        let meta = path.symlink_metadata().map_err(|e| e.to_string())?;
        if meta.is_symlink() || meta.uid() != 0 || meta.mode() & 0o022 != 0 {
            return Err(format!("untrusted service path {}", path.display()));
        }
    }
    Ok(())
}

#[cfg(unix)]
struct Previous {
    target: PathBuf,
    backup: PathBuf,
}

#[cfg(unix)]
impl Previous {
    fn save(target: &Path) -> std::io::Result<Self> {
        let backup = target.with_file_name(format!(".rivulet-previous-{}", std::process::id()));
        let _ = std::fs::remove_file(&backup);
        std::fs::hard_link(target, &backup)?;
        Ok(Self {
            target: target.to_owned(),
            backup,
        })
    }

    fn commit(mut self) {
        let _ = std::fs::remove_file(std::mem::take(&mut self.backup));
    }
}

#[cfg(unix)]
impl Drop for Previous {
    fn drop(&mut self) {
        if !self.backup.as_os_str().is_empty() {
            if let Err(e) = std::fs::rename(&self.backup, &self.target) {
                tracing::error!("cannot roll back the service executable: {e}");
            } else {
                let _ = std::fs::remove_file(&self.backup);
            }
        }
    }
}

/// Why `daemon.update` refuses `source`.
#[cfg(unix)]
fn update_refused(code: ErrorCode, message: impl Into<String>, reason: Reason) -> RpcError {
    RpcError::new(code, message).with_reason(reason)
}

/// Copies the executable at `source`, an app bundle's kernel, over `target`.
#[cfg(unix)]
pub(crate) fn install(
    source: &Path,
    target: &Path,
    signatures: &impl crate::codesign::Signatures,
    seal: Option<&rivulet_engine::KernelSeal>,
) -> Result<(), RpcError> {
    put(&bundled(source)?, target, signatures, seal)
}

/// Copies the executable at `source` over `target`: into a new file beside
/// `target`, which is checked, then renamed over it. The check is on the copy
/// in the service's directory, which only root changes, so replacing `source`
/// meanwhile changes nothing. Processes running the old file keep it.
#[cfg(unix)]
fn put(
    source: &Path,
    target: &Path,
    signatures: &impl crate::codesign::Signatures,
    seal: Option<&rivulet_engine::KernelSeal>,
) -> Result<(), RpcError> {
    use std::io::Write as _;
    let dir = target.parent().ok_or_else(|| {
        upgrade_failure("install", format!("{} has no directory", target.display()))
    })?;
    let name = target.file_name().unwrap_or_default().to_string_lossy();
    let temp = dir.join(format!(".{name}.update-{}", std::process::id()));
    let _ = std::fs::remove_file(&temp);
    let failed = |e: std::io::Error| {
        upgrade_failure("install", format!("cannot copy to {}: {e}", temp.display()))
    };
    let copied = (|| -> std::io::Result<()> {
        use std::os::unix::fs::OpenOptionsExt;
        let mut from = std::fs::File::options()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(source)?;
        if !from.metadata()?.is_file() {
            return Err(std::io::Error::other("not a regular file"));
        }
        let mut to = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o700)
            .open(&temp)?;
        use std::io::Read as _;
        let limit = if signatures.own_team().is_some() {
            512 << 20
        } else {
            seal.map_or(0, rivulet_engine::KernelSeal::size)
        };
        let n = std::io::copy(&mut (&mut from).take(limit + 1), &mut to)?;
        if n > limit && limit != 0 {
            return Err(std::io::Error::other("kernel exceeds authorized size"));
        }
        to.flush()?;
        if rustix::process::geteuid().is_root() {
            rustix::fs::fchown(
                &to,
                Some(rustix::process::Uid::ROOT),
                Some(rustix::process::Gid::ROOT),
            )?;
        }
        to.sync_all()
    })();
    let checked = copied.map_err(failed).and_then(|()| {
        crate::codesign::may_install(&temp, signatures, seal).map_err(|refusal| match refusal {
            crate::codesign::InstallRefusal::Digest(why) => permission_denied(why),
            crate::codesign::InstallRefusal::Unsigned => update_refused(
                ErrorCode::Unsupported,
                "this kernel has no team signature; install new kernels as an administrator",
                Reason::service_update_unsupported(),
            ),
            crate::codesign::InstallRefusal::Signature { team, why } => update_refused(
                ErrorCode::Internal,
                format!("{} cannot be installed: {why}", source.display()),
                Reason::service_update_signature(team),
            ),
        })
    });
    let renamed = checked.and_then(|()| {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&temp, std::fs::Permissions::from_mode(0o755)).map_err(failed)?;
        std::fs::rename(&temp, target).map_err(|e| {
            upgrade_failure(
                "install",
                format!("cannot replace {}: {e}", target.display()),
            )
        })
    });
    if renamed.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    renamed?;
    if let Ok(dir) = std::fs::File::open(dir) {
        let _ = dir.sync_all();
    }
    Ok(())
}

/// `path`, resolved, if it is the kernel inside an app bundle
/// (`….app/Contents/Helpers/rivulet`).
#[cfg(unix)]
fn bundled(path: &Path) -> Result<PathBuf, RpcError> {
    let refuse = |p: &Path| {
        update_refused(
            ErrorCode::InvalidParams,
            format!(
                "{} is not the kernel of an app bundle (….app/Contents/Helpers/rivulet)",
                p.display()
            ),
            Reason::service_update_source(p.display().to_string()),
        )
    };
    if path.is_symlink() {
        return Err(refuse(path));
    }
    let resolved = path.canonicalize().map_err(|_| refuse(path))?;
    let names: Vec<_> = resolved
        .components()
        .rev()
        .take(4)
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    let bundle = matches!(
        names.as_slice(),
        [file, helpers, contents, app]
            if file == "rivulet" && helpers == "Helpers" && contents == "Contents"
                && app.len() > ".app".len() && app.ends_with(".app")
    );
    if !bundle || !resolved.is_file() {
        return Err(refuse(&resolved));
    }
    Ok(resolved)
}

/// The ownership rule for `path` and its directory.
#[cfg(unix)]
fn ownership(path: &Path) -> Result<(), String> {
    let me = rustix::process::geteuid().as_raw();
    let check = |p: &Path| -> Result<(), String> {
        let meta = std::fs::metadata(p).map_err(|e| format!("cannot read {}: {e}", p.display()))?;
        if meta.uid() != 0 && meta.uid() != me {
            return Err(format!(
                "{} belongs to another user; the daemon only runs executables of its own user or root",
                p.display()
            ));
        }
        if meta.mode() & 0o022 != 0 {
            return Err(format!(
                "{} can be changed by other users; the daemon does not run it",
                p.display()
            ));
        }
        Ok(())
    };
    check(path)?;
    match path.parent() {
        Some(dir) => check(dir),
        None => Ok(()),
    }
}

/// The new process's side, before its engine starts: what the old process
/// offered.
pub(crate) struct Takeover {
    pub channel: Channel,
    pub inheritance: Inheritance,
    #[cfg(unix)]
    pub control: std::os::unix::net::UnixListener,
    pub http: Option<(SocketAddr, std::net::TcpListener)>,
    pub old_pid: u32,
    pub old_build: String,
}

impl Takeover {
    /// Connects to the old process at `path` and takes its offer.
    pub async fn connect(path: &Path, build: &str) -> Result<Self, String> {
        #[cfg(unix)]
        let stream = UnixStream::connect(path)
            .await
            .map_err(|e| format!("cannot reach the old process at {}: {e}", path.display()))?;
        #[cfg(unix)]
        let channel = Channel::new(stream);
        #[cfg(windows)]
        let channel = windows::connect(path)?;
        let version = std::env::var(TEST_VERSION_ENV)
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(upgrade::VERSION);
        channel
            .send(
                &Message::Hello {
                    version,
                    build: build.into(),
                    pid: std::process::id(),
                },
                Parcel::new(),
            )
            .await
            .map_err(|e| format!("cannot talk to the old process: {e}"))?;
        let (message, mut parcel) = channel
            .recv::<Message>()
            .await
            .map_err(|e| format!("cannot read from the old process: {e}"))?;
        match message {
            Message::Offer {
                build,
                pid,
                engine,
                #[cfg(unix)]
                control,
                http,
            } => {
                let inheritance = Inheritance::from_offer(*engine, &mut parcel)
                    .map_err(|e| format!("cannot take over: {e}"))?;
                #[cfg(unix)]
                let control = std::os::unix::net::UnixListener::from(
                    parcel.take(control).map_err(|e| e.to_string())?,
                );
                let http = match http {
                    Some((listen, fd)) => Some((
                        listen,
                        std::net::TcpListener::from(parcel.take(fd).map_err(|e| e.to_string())?),
                    )),
                    None => None,
                };
                Ok(Self {
                    channel,
                    inheritance,
                    #[cfg(unix)]
                    control,
                    http,
                    old_pid: pid,
                    old_build: build,
                })
            }
            Message::Refused { reason } => Err(reason),
            other => Err(format!(
                "unexpected message from the old process: {other:?}"
            )),
        }
    }
}

/// What is left of a [`Takeover`] once the control socket is served.
pub(crate) struct Resumed {
    pub channel: Channel,
    pub inheritance: Inheritance,
    pub http: Option<(SocketAddr, std::net::TcpListener)>,
    pub old_pid: u32,
    pub old_build: String,
}

impl Takeover {
    /// Serves the old process's control socket, at `path`. Its file belongs
    /// to the old process until this one took over ([`Site::owns_control`]):
    /// a failed start must leave it.
    pub fn serve(self, path: &Path, options: ServerOptions) -> std::io::Result<(Server, Resumed)> {
        #[cfg(windows)]
        let server = Server::adopt_pipe(path, options)?;
        #[cfg(unix)]
        let server = Server::from_listener(path, self.control, options)?;
        #[cfg(unix)]
        server.keep_path().store(true, Ordering::SeqCst);
        let resumed = Resumed {
            channel: self.channel,
            inheritance: self.inheritance,
            http: self.http,
            old_pid: self.old_pid,
            old_build: self.old_build,
        };
        Ok((server, resumed))
    }
}

/// The new process after its engine started: says it is ready and waits
/// for the old process to stop admitting.
pub(crate) async fn ready(channel: &Channel) -> Result<(EngineCommit, Parcel), String> {
    channel
        .send(&Message::Ready, Parcel::new())
        .await
        .map_err(|e| format!("cannot talk to the old process: {e}"))?;
    let (message, parcel) = channel
        .recv::<Message>()
        .await
        .map_err(|e| format!("the old process went away before handing over: {e}"))?;
    match message {
        Message::Commit { engine } => Ok((*engine, parcel)),
        other => Err(format!(
            "unexpected message from the old process: {other:?}"
        )),
    }
}

/// All preparation, including starting the dormant stack and installing
/// the successor filters, precedes this short exclusive-session exchange.
#[cfg(windows)]
pub(crate) async fn switch_sessions(channel: &Channel, engine: &Engine) -> Result<(), String> {
    channel
        .send(&Message::SessionsReady, Parcel::new())
        .await
        .map_err(|e| e.to_string())?;
    let (message, _) = channel.recv::<Message>().await.map_err(|e| e.to_string())?;
    if !matches!(message, Message::SessionsReleased) {
        return Err("expected the old Wintun sessions to end".into());
    }
    engine.start_sessions()
}

/// Tells the old process something failed.
pub(crate) async fn fail(channel: &Channel, reason: String) {
    let _ = channel
        .send(&Message::Failed { reason }, Parcel::new())
        .await;
}

/// Tells the old process this one took over.
pub(crate) async fn committed(channel: &Channel) -> Result<(), String> {
    channel
        .send(&Message::Committed, Parcel::new())
        .await
        .map_err(|e| format!("cannot talk to the old process: {e}"))
}

/// Follows the old process's reports until it is done or gone.
pub(crate) async fn follow(channel: Channel, engine: Engine) {
    loop {
        match channel.recv::<Message>().await {
            Ok((Message::Flows { flows }, _)) => engine.old_flows(flows),
            Ok((Message::Traffic { traffic }, _)) if traffic.has_completions() => {
                // Replay may have to flush the timeline. Preserve report
                // order without doing the file work on a runtime thread.
                let owner = engine.clone();
                if tokio::task::spawn_blocking(move || owner.old_traffic(&traffic))
                    .await
                    .is_err()
                {
                    break;
                }
            }
            Ok((Message::Traffic { traffic }, _)) => engine.old_traffic(&traffic),
            // `done` and the end of the stream both mean it is gone.
            Ok((Message::Done, _)) | Err(_) => break,
            Ok(_) => {}
        }
    }
    engine.old_gone();
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::codesign::tests::Fake;

    const TEAM: Option<&str> = Some("ABCDE12345");

    /// An app bundle with a kernel, and the service's program beside it.
    fn layout() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let helpers = dir.path().join("Rivulet.app/Contents/Helpers");
        std::fs::create_dir_all(&helpers).unwrap();
        let source = helpers.join("rivulet");
        std::fs::write(&source, b"new").unwrap();
        let libexec = dir.path().join("libexec");
        std::fs::create_dir_all(&libexec).unwrap();
        let target = libexec.join("rivulet");
        std::fs::write(&target, b"old").unwrap();
        (dir, source, target)
    }

    fn leftovers(target: &Path) -> Vec<String> {
        std::fs::read_dir(target.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n != "rivulet")
            .collect()
    }

    #[test]
    fn a_kernel_signed_by_the_team_replaces_the_program() {
        let (_dir, source, target) = layout();
        let fake = Fake {
            team: TEAM,
            file: Ok(()),
            peer: Ok(()),
            hardened: Ok(()),
        };
        install(&source, &target, &fake, None).unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"new");
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&target).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o755);
        assert!(leftovers(&target).is_empty());
    }

    #[test]
    fn a_kernel_signed_otherwise_leaves_the_program() {
        let (_dir, source, target) = layout();
        for (file, hardened) in [(Err("not the team"), Ok(())), (Ok(()), Err("no runtime"))] {
            let fake = Fake {
                team: TEAM,
                file,
                peer: Ok(()),
                hardened,
            };
            let error = install(&source, &target, &fake, None).unwrap_err();
            assert_eq!(
                error.reason_code,
                Some(rivulet_control::ReasonCode::ServiceUpdateSignature)
            );
            assert_eq!(std::fs::read(&target).unwrap(), b"old");
            assert!(leftovers(&target).is_empty());
        }
        let unsigned = Fake {
            team: None,
            file: Ok(()),
            peer: Ok(()),
            hardened: Ok(()),
        };
        let error = install(&source, &target, &unsigned, None).unwrap_err();
        assert_eq!(
            error.reason_code,
            Some(rivulet_control::ReasonCode::ServiceUpdateUnsupported)
        );
        assert_eq!(std::fs::read(&target).unwrap(), b"old");
    }

    #[test]
    fn symlink_input_and_failed_handover_keep_the_installed_kernel() {
        let (dir, source, target) = layout();
        let fake = Fake {
            team: TEAM,
            file: Ok(()),
            peer: Ok(()),
            hardened: Ok(()),
        };
        let second = dir.path().join("Second.app/Contents/Helpers/rivulet");
        std::fs::create_dir_all(second.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(&source, &second).unwrap();
        assert!(install(&second, &target, &fake, None).is_err());
        {
            let _previous = Previous::save(&target).unwrap();
            install(&source, &target, &fake, None).unwrap();
            std::fs::write(&source, b"not the verified program").unwrap();
            assert_eq!(std::fs::read(&target).unwrap(), b"new");
        }
        assert_eq!(std::fs::read(&target).unwrap(), b"old");
        assert!(leftovers(&target).is_empty());
    }

    #[test]
    fn only_an_app_bundles_kernel_is_installed() {
        let (dir, _source, target) = layout();
        let fake = Fake {
            team: TEAM,
            file: Ok(()),
            peer: Ok(()),
            hardened: Ok(()),
        };
        let loose = dir.path().join("rivulet");
        std::fs::write(&loose, b"new").unwrap();
        let other = dir.path().join("Rivulet.app/Contents/Helpers/other");
        std::fs::write(&other, b"new").unwrap();
        let bare = dir.path().join(".app/Contents/Helpers");
        std::fs::create_dir_all(&bare).unwrap();
        std::fs::write(bare.join("rivulet"), b"new").unwrap();
        // A link into the bundle counts as the bundle's file, a link out of
        // it as where it points.
        let link = dir.path().join("Linked.app/Contents/Helpers");
        std::fs::create_dir_all(&link).unwrap();
        std::os::unix::fs::symlink(&loose, link.join("rivulet")).unwrap();
        for path in [
            loose.clone(),
            other,
            bare.join("rivulet"),
            link.join("rivulet"),
            dir.path().join("Missing.app/Contents/Helpers/rivulet"),
        ] {
            let error = install(&path, &target, &fake, None).unwrap_err();
            assert_eq!(
                error.reason_code,
                Some(rivulet_control::ReasonCode::ServiceUpdateSource),
                "{}",
                path.display()
            );
        }
        assert_eq!(std::fs::read(&target).unwrap(), b"old");
    }
}
