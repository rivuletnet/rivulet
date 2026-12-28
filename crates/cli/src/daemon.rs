//! `rivulet run`: the daemon in the foreground.
use crate::{
    Failure,
    args::{LogLevel, RunArgs},
    check::config_diagnostics,
    paths::Paths,
    registry,
    relaunch::Relaunch,
    remote::Remote,
    signals::{Sig, Signals},
    upgrade::{Resumed, Retired, Site, Takeover},
};
use rivulet_control::{
    ClosingCause, Event, EventKind, EventSource, Lifecycle, LocalUsers, Notice, ReloadFailure,
    Server, ServerOptions, Update,
    types::{ConfigInput, LogEntry, LogLevel as Level, LogQuery},
};
use rivulet_engine::{Engine, EngineError, EngineOptions, FlowPolicy, upgrade::InheritanceSlot};
use std::{
    io,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::{
    sync::{mpsc, oneshot},
    time::Instant,
};
use tracing::{debug, error, info, level_filters::LevelFilter, trace, warn};

/// Actor recorded in the history for reloads triggered by `SIGHUP`.
const SIGHUP_ACTOR: &str = "SIGHUP";

pub(crate) fn init_logging(level: LogLevel) {
    init_logging_to(level, io::stderr);
}

/// [`init_logging`] to `writer` instead of standard error.
pub(crate) fn init_logging_to<W>(level: LogLevel, writer: W)
where
    W: for<'a> tracing_subscriber::fmt::MakeWriter<'a> + Send + Sync + 'static,
{
    let level = match level {
        LogLevel::Off => LevelFilter::OFF,
        LogLevel::Error => LevelFilter::ERROR,
        LogLevel::Warn => LevelFilter::WARN,
        LogLevel::Info => LevelFilter::INFO,
        LogLevel::Debug => LevelFilter::DEBUG,
        LogLevel::Trace => LevelFilter::TRACE,
    };
    // A failed write is dropped: by default the subscriber reports it with
    // `eprintln!`, which panics when standard error is a pipe nobody reads
    // any more (a supervised kernel's, after the supervisor died).
    tracing_subscriber::fmt()
        .with_writer(writer)
        .with_max_level(level)
        .with_target(false)
        .log_internal_errors(false)
        .init();
}

/// The least severe level the engine keeps for `rivulet logs`: `info`, or
/// more when standard error asks for more.
fn kept_level(level: LogLevel) -> Level {
    match level {
        LogLevel::Debug => Level::Debug,
        LogLevel::Trace => Level::Trace,
        LogLevel::Off | LogLevel::Error | LogLevel::Warn | LogLevel::Info => Level::Info,
    }
}

/// Runs the daemon until SIGINT or SIGTERM, or until it handed over to a
/// new process and finished its flows.
pub(crate) fn run(paths: Paths, config: PathBuf, args: &RunArgs) -> Result<(), Failure> {
    let block = crate::block::inherited(&paths.runtime_dir);
    init_logging(args.log_level);
    rivulet_engine::check_state_dir(&paths.state_dir).map_err(|e| Failure::new(e.to_string()))?;
    if paths.scope == crate::paths::Scope::System {
        paths.secure()?;
    }
    // Read now: a new build may replace the file later.
    let exe = std::env::current_exe()
        .and_then(|e| e.canonicalize())
        .map_err(|e| Failure::new(format!("cannot find the rivulet executable: {e}")))?;
    #[cfg(target_os = "linux")]
    rivulet_engine::reserve_open_files();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| Failure::new(format!("cannot start the async runtime: {e}")))?;
    // Earlier service definitions and supervisors passed an explicit 10,
    // including when starting a replacement binary. Apply the new default
    // on ordinary exit only. Respect explicit flags on manual invocations.
    #[cfg(unix)]
    let installed = std::env::var_os(crate::block::STORE).is_some();
    #[cfg(windows)]
    let installed = rivulet_windows::session::is_system();
    let shutdown_timeout =
        if installed && args.supervisor_pid.is_some() && args.shutdown_timeout == 10 {
            crate::args::DEFAULT_SHUTDOWN_TIMEOUT
        } else {
            args.shutdown_timeout
        };
    let relaunch = Relaunch {
        paths: paths.clone(),
        config: config.clone(),
        log_level: args.log_level,
        shutdown_timeout: args.shutdown_timeout,
        allow_console_user: args.allow_console_user,
        ios_shape: args.shape.is_some(),
    };
    let result = runtime.block_on(serve(
        args.allow_console_user,
        args.supervisor_pid,
        paths,
        config,
        Duration::from_secs(shutdown_timeout),
        kept_level(args.log_level),
        Start {
            exe,
            relaunch,
            takeover: args.takeover.clone(),
            block,
        },
    ));
    // Blocking lookups still in flight must not hold the exit.
    runtime.shutdown_timeout(Duration::from_secs(1));
    result
}

/// Explains why the engine could not start.
fn start_failure(config: &Path, error: EngineError) -> Failure {
    let rpc = error.to_rpc();
    match error {
        EngineError::Invalid(list) => Failure::explained(
            rpc,
            format!(
                "{}{} is invalid; not starting",
                config_diagnostics(config, &list),
                config.display()
            ),
        ),
        EngineError::Prepare {
            component, message, ..
        } => Failure::explained(
            rpc,
            format!(
                "cannot start {} '{}': {message}",
                kind_name(&component),
                component.tag
            ),
        ),
        other => Failure::new(format!("cannot start: {other}")),
    }
}

fn kind_name(id: &rivulet_config::ComponentId) -> String {
    serde_json::to_value(id.kind)
        .ok()
        .and_then(|v| v.as_str().map(|s| s.replace('_', " ")))
        .unwrap_or_default()
}

async fn bind_control(socket: &Path, options: ServerOptions) -> Result<Server, Failure> {
    Server::bind(socket, options)
        .await
        .map_err(|e| match e.kind() {
            io::ErrorKind::AddrInUse | io::ErrorKind::WouldBlock => Failure::new(format!(
                "another rivulet is already running: control socket {} is in use",
                socket.display()
            )),
            _ => Failure::new(format!(
                "cannot create control socket {}: {e}",
                socket.display()
            )),
        })
}

/// Where a service's control server reports its clients: an app's service
/// remembers the apps ([`crate::apps`]).
fn followed_clients(service: bool, state_dir: &Path) -> Option<mpsc::UnboundedSender<i32>> {
    #[cfg(target_os = "macos")]
    if service {
        let (tx, rx) = mpsc::unbounded_channel();
        tokio::spawn(crate::apps::follow_clients(rx, state_dir.into()));
        return Some(tx);
    }
    let _ = (service, state_dir);
    None
}

/// How the daemon was started, for an upgrade.
struct Start {
    /// The executable it started from.
    exe: PathBuf,
    relaunch: Relaunch,
    /// Take over from the process listening here instead of starting
    /// afresh.
    takeover: Option<PathBuf>,
    /// The rules of `tun.block_when_down`, if the service keeps them.
    block: Option<Arc<rivulet_tun::Block>>,
}

#[allow(clippy::too_many_arguments)]
async fn serve(
    allow_console_user: bool,
    supervisor: Option<u32>,
    paths: Paths,
    config: PathBuf,
    shutdown_timeout: Duration,
    log_level: Level,
    start: Start,
) -> Result<(), Failure> {
    let mut signals = Signals::new()?;
    if let Some(pid) = supervisor {
        crate::lifeline::exit_with(pid)?;
        #[cfg(windows)]
        crate::upgrade::windows::attach(pid);
    }
    // The control socket comes first: a second instance fails here without
    // touching the first one's listening ports.
    let local_users = if allow_console_user {
        LocalUsers::current().with_console_user()
    } else {
        LocalUsers::current()
    };
    let options = ServerOptions {
        local_users: local_users.clone(),
        clients: followed_clients(supervisor.is_some(), &paths.state_dir),
        ..ServerOptions::default()
    };
    // Taking over: the old process's sockets instead of binding them.
    let takeover = match &start.takeover {
        Some(path) => Some(
            Takeover::connect(path, crate::BUILD)
                .await
                .map_err(|e| Failure::new(format!("cannot take over: {e}")))?,
        ),
        None => None,
    };
    let (server, takeover) = match takeover {
        Some(takeover) => {
            let (server, resumed) = takeover.serve(&paths.socket, options).map_err(|e| {
                Failure::new(format!(
                    "cannot take over control socket {}: {e}",
                    paths.socket.display()
                ))
            })?;
            let Resumed {
                channel,
                inheritance,
                http,
                old_pid,
                old_build,
            } = resumed;
            info!("taking over from process {old_pid} ({old_build})");
            (server, Some((channel, inheritance, http, old_pid)))
        }
        None => (bind_control(&paths.socket, options).await?, None),
    };
    let mut options = EngineOptions::new(&paths.state_dir, &paths.cache_dir);
    let poll = options.rule_set_poll_interval;
    options.config_dir = config.parent().map(Path::to_path_buf);
    options.config_file = Some(config.clone());
    options.log_level = log_level;
    options.sleep_notifications = true;
    options.watch_network = true;
    options.block = start.block.clone();
    options.build = crate::BUILD.into();
    if start.relaunch.ios_shape {
        use rivulet_core::ios_shape;
        options.apply_ios_shape();
        info!(
            "iOS shape: memory={} bytes, pool={} bytes, flows={}, MTU cap={}, queues={}, vnet_hdr=off, idle_spin={:?}, splice=off",
            ios_shape::MEMORY_LIMIT,
            ios_shape::BUFFER_POOL,
            ios_shape::MAX_FLOWS,
            ios_shape::MTU,
            ios_shape::QUEUES,
            ios_shape::IDLE_SPIN
        );
    }
    let (takeover, inherited_http) = match takeover {
        Some((channel, inheritance, http, old_pid)) => {
            options.inherit = Some(InheritanceSlot::new(inheritance));
            options.hold_inbounds = true;
            (Some((channel, old_pid)), http)
        }
        None => (None, None),
    };
    let engine = match Engine::start_from_file(registry(), options).await {
        Ok(engine) => engine,
        Err(e) => {
            let failure = start_failure(&config, e);
            if let Some((channel, _)) = &takeover {
                crate::upgrade::fail(channel, failure.message().unwrap_or_default().into()).await;
            }
            return Err(failure);
        }
    };
    let printer = Arc::new(Printer::default());
    tokio::spawn(print_logs(engine.clone(), printer.clone()));
    let http_slot: Arc<std::sync::Mutex<Option<crate::remote::HttpHandle>>> = Arc::default();
    let mut remote = Remote::new(engine.clone(), local_users, poll, http_slot.clone());
    let followed = match takeover {
        Some((channel, old_pid)) => {
            engine.set_previous_process(Some(old_pid));
            // Nothing is admitted until the old process stops admitting.
            let (commit, mut parcel) = match crate::upgrade::ready(&channel).await {
                Ok(commit) => commit,
                Err(message) => {
                    engine.shutdown();
                    return Err(Failure::new(format!("cannot take over: {message}")));
                }
            };
            if let Err(message) = engine.take_over(commit, &mut parcel).await {
                // The old process goes on when this one goes away; nothing
                // here may undo what it still owns.
                crate::upgrade::fail(&channel, message.clone()).await;
                error!("cannot take over: {message}");
                std::process::exit(1);
            }
            #[cfg(windows)]
            if let Err(message) = crate::upgrade::switch_sessions(&channel, &engine).await {
                crate::upgrade::fail(&channel, message.clone()).await;
                error!("cannot take over Wintun: {message}");
                std::process::exit(1);
            }
            remote.inherit(inherited_http);
            if let Err(message) = remote.apply(true).await {
                engine.control_problem(rivulet_control::ControlProblem::HttpFailed {
                    error: message,
                    kept: false,
                });
            }
            Some(channel)
        }
        None => {
            if let Err(message) = remote.apply(true).await {
                engine.shutdown();
                return Err(Failure::new(format!(
                    "cannot start the control HTTP port: {message}"
                )));
            }
            None
        }
    };
    let (stop_remote, remote_stopped) = oneshot::channel::<()>();
    let remote = tokio::spawn(remote.follow(async {
        let _ = remote_stopped.await;
    }));
    engine.lifecycle(Lifecycle::Started {
        build: crate::BUILD.into(),
        generation: engine.generation(),
        config: Some(config.display().to_string()),
        control_socket: Some(paths.socket.display().to_string()),
    });

    let (retired_tx, mut retired_rx) = mpsc::unbounded_channel();
    #[cfg(windows)]
    crate::update_windows::register(&engine, &start.exe, supervisor, &paths.state_dir);
    let site = Arc::new(Site::new(
        start.exe,
        start.relaunch,
        supervisor,
        &server,
        http_slot,
        crate::BUILD.into(),
        retired_tx,
    ));
    site.install(&engine);
    let (stop_control, stopped) = oneshot::channel::<()>();
    let control = tokio::spawn(
        server.serve(Arc::new(engine.clone()), engine.events(), async {
            let _ = stopped.await;
        }),
    );
    if let Some(channel) = followed {
        site.owns_control();
        if let Err(message) = crate::upgrade::committed(&channel).await {
            engine.lifecycle(Lifecycle::HandoverUnconfirmed { error: message });
        }
        engine.lifecycle(Lifecycle::TookOver);
        tokio::spawn(crate::upgrade::follow(channel, engine.clone()));
    }
    let mut control = std::pin::pin!(control);
    let mut retired = None;
    #[cfg(target_os = "linux")]
    let restart = site.restart_direct.notified();
    #[cfg(not(target_os = "linux"))]
    let restart = std::future::pending::<()>();
    tokio::pin!(restart);
    #[cfg(target_os = "linux")]
    let mut restart_requested = false;
    let failure = loop {
        tokio::select! {
            () = &mut restart => {
                #[cfg(target_os = "linux")]
                { restart_requested = true; }
                break None;
            }
            signal = signals.next() => match signal {
                Sig::Hup => reload(&engine, &config).await,
                Sig::Int | Sig::Term => {
                    engine.lifecycle(Lifecycle::Stopping { signal: signal.name().into() });
                    break None;
                }
            },
            Some(handed) = retired_rx.recv() => {
                retired = Some(handed);
                break None;
            }
            result = &mut control => {
                let error = match result {
                    Ok(Ok(())) => None,
                    Ok(Err(e)) => Some(e.to_string()),
                    Err(e) => Some(e.to_string()),
                };
                let message = error
                    .as_ref()
                    .map_or("control server stopped".to_string(), |e| format!("control server failed: {e}"));
                engine.lifecycle(Lifecycle::ControlStopped { error });
                break Some(Failure::new(message));
            }
        }
    };
    let _ = stop_control.send(());
    let _ = stop_remote.send(());
    if let Some(retired) = retired {
        let _ = remote.await;
        // The control socket's file stays for the new process.
        let _ = control.await;
        drain_handed_over(&engine, &mut signals, retired).await;
        engine.shutdown();
        printer.catch_up(&engine);
        info!("handed over; stopped");
        return Ok(());
    }
    // Give the network back before waiting for clients. The grace period
    // for existing flows starts when we stop admitting new ones. A handover
    // above must never undo the successor's routes or proxy settings.
    engine.release_network();
    let closing = async {
        if failure.is_none() {
            let _ = tokio::join!(control, drain(&engine, &mut signals, shutdown_timeout));
        }
    };
    let _ = tokio::join!(remote, engine.leave_links(), closing);
    engine.stop_accepting();
    engine.shutdown();
    // Entries logged just now may not have reached the printer yet.
    printer.catch_up(&engine);
    info!("stopped");
    #[cfg(target_os = "linux")]
    if restart_requested {
        use std::os::unix::process::CommandExt;
        let error = std::process::Command::new(&site.exe)
            .args(site.relaunch.run_args(None, None))
            .exec();
        return Err(Failure::new(format!("cannot restart the kernel: {error}")));
    }
    failure.map_or(Ok(()), Err)
}

/// Waits for open flows to finish, up to `timeout` or another SIGINT/SIGTERM.
/// The engine no longer accepts new clients meanwhile.
async fn drain(engine: &Engine, signals: &mut Signals, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    let open = engine.draining_flow_count();
    if open == 0 {
        return;
    }
    engine.lifecycle(Lifecycle::Draining {
        open: open as u64,
        timeout_s: timeout.as_secs(),
    });
    loop {
        tokio::select! {
            () = engine.drained() => return,
            () = tokio::time::sleep_until(deadline) => {
                engine.lifecycle(Lifecycle::ClosingFlows {
                    open: engine.draining_flow_count() as u64,
                    cause: ClosingCause::Timeout,
                    signal: None,
                });
                return;
            }
            signal = signals.next() => {
                if !matches!(signal, Sig::Hup) {
                    engine.lifecycle(Lifecycle::ClosingFlows {
                        open: engine.draining_flow_count() as u64,
                        cause: ClosingCause::Signal,
                        signal: Some(signal.name().into()),
                    });
                    return;
                }
            }
        }
    }
}

/// After handing over: waits for the flows here to finish, up to the drain
/// deadline or SIGINT/SIGTERM, telling the new process about them
/// meanwhile. SIGHUP does nothing: the new process owns the configuration.
async fn drain_handed_over(engine: &Engine, signals: &mut Signals, retired: Retired) {
    let Retired {
        drain,
        deadline,
        stop_reports,
        reports,
    } = retired;
    let mut tick = tokio::time::interval(Duration::from_millis(100));
    loop {
        tokio::select! {
            _ = tick.tick() => {
                if engine.draining_flow_count() == 0 {
                    engine.lifecycle(Lifecycle::HandedOver);
                    break;
                }
            }
            () = tokio::time::sleep_until(deadline) => {
                engine.lifecycle(Lifecycle::ClosingFlows {
                    open: engine.draining_flow_count() as u64,
                    cause: ClosingCause::HandoverTimeout,
                    signal: None,
                });
                break;
            }
            signal = signals.next() => {
                if !matches!(signal, Sig::Hup) {
                    engine.lifecycle(Lifecycle::ClosingFlows {
                        open: engine.draining_flow_count() as u64,
                        cause: ClosingCause::Signal,
                        signal: Some(signal.name().into()),
                    });
                    break;
                }
                engine.lifecycle(Lifecycle::ReloadIgnored);
            }
        }
    }
    if engine.draining_flow_count() != 0 {
        drain.close_flows();
        // Cancellation wakes the relay tasks. Give them a bounded chance
        // to enqueue their final records before sending the last report.
        let _ = tokio::time::timeout(Duration::from_secs(1), async {
            while engine.draining_flow_count() != 0 {
                tick.tick().await;
            }
        })
        .await;
    }
    let _ = stop_reports.send(());
    let _ = tokio::time::timeout(Duration::from_secs(2), reports).await;
}

/// Re-reads the configuration file and applies it, keeping established flows.
async fn reload(engine: &Engine, config: &Path) {
    let view = engine.config_view();
    let base = view.generation;
    let base_dir = config.parent();
    let config = view.file.path.as_deref().map(Path::new).unwrap_or(config);
    engine.lifecycle(Lifecycle::Reloading {
        config: config.display().to_string(),
    });
    let text = match std::fs::read_to_string(config) {
        Ok(text) => text,
        Err(e) => {
            engine.lifecycle(Lifecycle::ReloadFailed {
                cause: ReloadFailure::Read,
                error: Some(e.to_string()),
                config: Some(config.display().to_string()),
                keeping: None,
            });
            return;
        }
    };
    match engine
        .apply_from(
            base,
            &ConfigInput::Config(text),
            base_dir,
            Some(FlowPolicy::Keep),
            Some(SIGHUP_ACTOR.into()),
        )
        .await
    {
        Ok(generation) => engine.lifecycle(Lifecycle::Reloaded { generation }),
        Err(EngineError::Invalid(list)) => {
            for line in config_diagnostics(config, &list).lines() {
                engine.log(Level::Error, line);
            }
            engine.lifecycle(Lifecycle::ReloadFailed {
                cause: ReloadFailure::Invalid,
                error: None,
                config: None,
                keeping: Some(base),
            });
        }
        Err(e) => engine.lifecycle(Lifecycle::ReloadFailed {
            cause: ReloadFailure::Apply,
            error: Some(e.to_string()),
            config: None,
            keeping: Some(base),
        }),
    }
}

/// Writes log entries to standard error once each, in order.
#[derive(Default)]
struct Printer {
    /// Sequence number of the last entry written.
    last: std::sync::Mutex<u64>,
}
impl Printer {
    fn print(&self, entry: &LogEntry) {
        let mut last = self.last.lock().unwrap();
        if entry.seq > *last {
            emit(entry);
            *last = entry.seq;
        }
    }
    /// Writes the kept entries not written yet.
    fn catch_up(&self, engine: &Engine) {
        let kept = engine.logs(&LogQuery {
            limit: u32::MAX,
            ..LogQuery::default()
        });
        for entry in &kept.entries {
            self.print(entry);
        }
    }
}

/// Writes the engine's log to standard error, at the level each entry
/// has; the subscriber set up by [`init_logging`] filters them.
async fn print_logs(engine: Engine, printer: Arc<Printer>) {
    let mut entries = engine.events().subscribe(&[EventKind::Log]);
    // Entries kept while the engine started came before the subscription.
    printer.catch_up(&engine);
    drop(engine);
    loop {
        match entries.recv().await {
            Update::Lost(n) => warn!(lost = n, "log fell behind; entries dropped"),
            Update::Event(Notice {
                event: Event::Log(entry),
                ..
            }) => printer.print(&entry),
            Update::Event(_) | Update::There(_) | Update::Away(_) => {}
        }
    }
}

fn emit(entry: &LogEntry) {
    let message = rivulet_config::secrets::hide_text(&entry.message);
    match entry.level {
        Level::Error => error!("{message}"),
        Level::Warn => warn!("{message}"),
        Level::Info => info!("{message}"),
        Level::Debug => debug!("{message}"),
        Level::Trace => trace!("{message}"),
    }
}
