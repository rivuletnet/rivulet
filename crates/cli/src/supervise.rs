//! `rivulet supervise`: runs `rivulet run` as a child and keeps it answering
//! (a hung kernel must not leave the system without a network).
//!
//! Every check interval the supervisor connects to the control socket and
//! calls `daemon.info`, which the kernel answers on its main runtime
//! without taking any lock. No answer within the hang timeout means the
//! kernel is stuck: it is killed. When the kernel exits for any reason
//! the supervisor did not ask for, the system network changes it left
//! are reverted from the change journal (as `rivulet cleanup` does), and
//! the kernel is started again after a delay that doubles with each
//! failure in a row. After too many failures in a row the supervisor stops
//! restarting, leaves the network restored and waits for SIGHUP (try
//! again) or SIGTERM. `rivulet service status` shows why, from the status
//! file the supervisor keeps in the state directory.
//!
//! The service manager (launchd, systemd or Windows's) keeps the supervisor
//! itself alive, and stops the kernel with it: both are in one process group
//! (launchd) or control group (systemd); on Windows the kernel notices.
#[cfg_attr(unix, path = "supervise/unix.rs")]
#[cfg_attr(windows, path = "supervise/windows.rs")]
mod imp;
mod watch;

use crate::{
    Failure,
    args::SuperviseArgs,
    block::Keeper,
    paths::Paths,
    relaunch::Relaunch,
    signals::{Sig, Signals},
};
use imp::{Proc, Rendezvous};
use rivulet_control::{Client, methods::DaemonInfoMethod, types::Empty};
use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    io::Write as _,
    path::{Path, PathBuf},
    process::ExitStatus,
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    io::AsyncBufReadExt,
    time::{Instant, sleep, timeout},
};
use tracing::{error, info, warn};

/// File in the state directory with the supervisor's state.
pub(crate) const STATUS_FILE: &str = "supervisor.json";
/// Lines of the kernel's standard error kept to explain a failure.
const KEPT_LINES: usize = 5;
/// When the supervisor first checks a kernel that has not answered yet; the
/// wait doubles after each check up to [`STARTING_CHECK`]. A kernel usually
/// answers within tens of milliseconds, so its state shows soon after it does.
const FIRST_STARTING_CHECK: Duration = Duration::from_millis(50);
/// Longest wait between checks of a kernel that has not answered yet.
const STARTING_CHECK: Duration = Duration::from_secs(1);

/// When to check, when to give up and how long to wait between restarts.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Policy {
    /// Time between checks of a running kernel.
    pub check_interval: Duration,
    /// A check without an answer for this long means the kernel hangs.
    pub hang_timeout: Duration,
    /// A new kernel must answer its first check within this time.
    pub start_timeout: Duration,
    /// Delay before the first restart; doubles with each failure in a row.
    pub first_delay: Duration,
    /// Longest delay between restarts.
    pub longest_delay: Duration,
    /// Restarts in a row before the supervisor gives up.
    pub max_restarts: u32,
    /// A kernel running this long before it fails starts a new count.
    pub healthy_after: Duration,
}

/// What to do after the kernel failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Decision {
    /// Start it again after this delay.
    Restart(Duration),
    /// Stop restarting.
    GiveUp,
}

/// Counts failures in a row and decides about restarts.
#[derive(Debug)]
pub(crate) struct Restarts {
    policy: Policy,
    /// Failures in a row.
    failures: u32,
    started: Option<Instant>,
}
impl Restarts {
    pub fn new(policy: Policy) -> Self {
        Self {
            policy,
            failures: 0,
            started: None,
        }
    }
    /// A kernel was started at `now`.
    pub fn started(&mut self, now: Instant) {
        self.started = Some(now);
    }
    /// The kernel started last failed at `now`.
    pub fn failed(&mut self, now: Instant) -> Decision {
        if self
            .started
            .is_some_and(|s| now.saturating_duration_since(s) >= self.policy.healthy_after)
        {
            self.failures = 0;
        }
        self.started = None;
        self.failures += 1;
        if self.failures > self.policy.max_restarts {
            return Decision::GiveUp;
        }
        let doubling = 2u32.saturating_pow(self.failures - 1);
        Decision::Restart(
            self.policy
                .first_delay
                .saturating_mul(doubling)
                .min(self.policy.longest_delay),
        )
    }
    /// Starts counting anew (SIGHUP after giving up).
    pub fn reset(&mut self) {
        self.failures = 0;
    }
    /// Failures in a row.
    pub fn failures(&self) -> u32 {
        self.failures
    }
}

/// What a check found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Probe {
    /// The kernel answers.
    Answered,
    /// No answer yet from a kernel still starting.
    Waiting,
    /// The kernel hangs, for this reason.
    Hung(String),
}

/// Judges one check: `answer` is the check's outcome, `ready` whether the
/// kernel answered before, `running` how long it has run.
pub(crate) fn judge(
    policy: &Policy,
    answer: Result<(), String>,
    ready: bool,
    running: Duration,
) -> Probe {
    match answer {
        Ok(()) => Probe::Answered,
        Err(e) if ready => Probe::Hung(format!(
            "no answer on the control socket within {} s ({e})",
            policy.hang_timeout.as_secs()
        )),
        Err(e) if running >= policy.start_timeout => Probe::Hung(format!(
            "no answer on the control socket {} s after starting ({e})",
            policy.start_timeout.as_secs()
        )),
        Err(_) => Probe::Waiting,
    }
}

/// The supervisor's state, as written to [`STATUS_FILE`].
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct Status {
    /// The supervisor's process ID.
    pub pid: u32,
    /// `starting`, `running`, `restarting` or `stopped`.
    pub state: String,
    /// Since when, in Unix milliseconds.
    pub since_ms: u64,
    /// The kernel's process ID while one runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kernel_pid: Option<u32>,
    /// Restarts since the supervisor started.
    pub restarts: u64,
    /// Failures in a row.
    pub failures: u32,
    /// The last failure.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_failure: Option<FailureRecord>,
    /// The systemd unit it runs in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    /// Why the supervisor stopped restarting, while `state` is `stopped`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// One failure of the kernel.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct FailureRecord {
    /// When, in Unix milliseconds.
    pub at_ms: u64,
    /// What happened: the exit status and the kernel's last error, or why
    /// it was considered hung.
    pub reason: String,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// Reads the status file in `state_dir`.
pub(crate) fn read_status(state_dir: &Path) -> Option<Status> {
    let bytes = std::fs::read(state_dir.join(STATUS_FILE)).ok()?;
    serde_json::from_slice(&bytes).ok()
}

struct Reporter {
    path: PathBuf,
    status: Status,
    keeper: Arc<Keeper>,
}
impl Reporter {
    fn set(&mut self, state: &str, kernel: Option<u32>) {
        self.status.state = state.into();
        self.status.since_ms = now_ms();
        self.status.kernel_pid = kernel;
        if state != "stopped" {
            self.status.reason = None;
        }
        self.write();
        self.tell_blocked();
    }
    fn tell_blocked(&self) {
        // A kernel that runs says so itself (`daemon.info`).
        self.keeper.tell(self.status.state == "running", now_ms());
    }
    fn write(&self) {
        let mut tmp = self.path.clone().into_os_string();
        tmp.push(".tmp");
        let bytes = serde_json::to_vec_pretty(&self.status).expect("serializable");
        let written = std::fs::write(&tmp, bytes).and_then(|()| std::fs::rename(&tmp, &self.path));
        if let Err(e) = written {
            warn!("supervisor: cannot write {}: {e}", self.path.display());
        }
    }
}

/// Why watching a kernel ended.
enum Outcome {
    /// It exited on its own.
    Exited(ExitStatus),
    /// It stopped answering.
    Hung(String),
    /// SIGTERM or SIGINT: stop everything.
    Stop,
    /// The kernel asked to start over from this executable.
    Restart(PathBuf),
}

/// Runs the supervisor until SIGTERM or SIGINT.
pub(crate) fn run(paths: Paths, config: PathBuf, args: &SuperviseArgs) -> Result<(), Failure> {
    let keeper = Keeper::new(&paths.runtime_dir);
    rivulet_engine::check_state_dir(&paths.state_dir).map_err(|e| Failure::new(e.to_string()))?;
    if paths.scope == crate::paths::Scope::System {
        paths.secure()?;
    }
    if let Some(file) = &args.log_file {
        crate::logfile::open(file, args.log_max_size, args.log_keep).map_err(|e| {
            Failure::new(format!("cannot open the log file {}: {e}", file.display()))
        })?;
    }
    crate::daemon::init_logging_to(args.run.log_level, || crate::logfile::Writer);
    let keeper = Arc::new(keeper);
    let policy = Policy {
        check_interval: Duration::from_secs(args.check_interval.max(1)),
        hang_timeout: Duration::from_secs(args.hang_timeout.max(1)),
        start_timeout: Duration::from_secs(args.start_timeout.max(1)),
        first_delay: Duration::from_millis(args.restart_delay_ms.max(1)),
        longest_delay: Duration::from_secs(60),
        max_restarts: args.max_restarts,
        healthy_after: Duration::from_secs(60),
    };
    rivulet_engine::prepare_state_dir(&paths.state_dir).map_err(|e| {
        Failure::new(format!(
            "cannot create the state directory {}: {e}",
            paths.state_dir.display()
        ))
    })?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| Failure::new(format!("cannot start the async runtime: {e}")))?;
    // Only the service uninstalls itself, not a supervisor run by hand.
    #[cfg(target_os = "macos")]
    let apps = (keeper.unit.as_deref() == Some(crate::service::LABEL))
        .then(|| Arc::new(Mutex::new(crate::apps::Watch::new(&paths.state_dir))));
    #[cfg(target_os = "macos")]
    let service = paths.clone();
    let kernel = Kernel {
        #[cfg(target_os = "macos")]
        apps: apps.clone(),
        exe: std::env::current_exe()
            .map_err(|e| Failure::new(format!("cannot find the rivulet executable: {e}")))?,
        keeper,
        relaunch: Relaunch {
            paths,
            config,
            log_level: args.run.log_level,
            shutdown_timeout: args.run.shutdown_timeout,
            allow_console_user: args.run.allow_console_user,
            ios_shape: args.run.shape.is_some(),
        },
    };
    let work = async {
        let (next, draining) = imp::adopted(args)?;
        supervise(kernel, policy, next, draining).await
    };
    imp::serve(|| runtime.block_on(work))?;
    #[cfg(target_os = "macos")]
    if apps.is_some_and(|apps| apps.lock().unwrap().is_abandoned()) {
        return crate::service::uninstall_abandoned(&service);
    }
    Ok(())
}

/// How to start the kernel.
struct Kernel {
    exe: PathBuf,
    /// The apps the service belongs to.
    #[cfg(target_os = "macos")]
    apps: Option<Arc<Mutex<crate::apps::Watch>>>,
    /// The rules of `tun.block_when_down`, which it inherits.
    keeper: Arc<Keeper>,
    relaunch: Relaunch,
}
impl Kernel {
    /// The arguments of the supervised `rivulet run`.
    fn args(&self) -> Vec<std::ffi::OsString> {
        self.relaunch.run_args(Some(std::process::id()), None)
    }

    fn spawn(&self) -> std::io::Result<Proc> {
        Proc::spawn(&self.exe, self.args(), &self.keeper)
    }

    /// Returns when the service's apps are gone: then it stops, and [`run`]
    /// uninstalls it. To be asked again now and then, for apps that cannot be
    /// watched.
    async fn abandoned(&self) {
        #[cfg(target_os = "macos")]
        if let Some(apps) = &self.apps {
            crate::apps::abandoned(apps).await;
            info!("supervisor: the app is gone; uninstalling the service");
            return;
        }
        std::future::pending().await
    }

    /// Whether [`Self::abandoned`] has returned.
    fn is_abandoned(&self) -> bool {
        #[cfg(target_os = "macos")]
        if let Some(apps) = &self.apps {
            return apps.lock().unwrap().is_abandoned();
        }
        false
    }
}

/// Copies a kernel's standard error lines to the supervisor's, keeping
/// the last few.
fn forward_lines(
    reader: impl tokio::io::AsyncBufRead + Unpin + Send + 'static,
    kept: Arc<Mutex<VecDeque<String>>>,
) {
    tokio::spawn(async move {
        let mut lines = reader.lines();
        while let Ok(Some(mut line)) = lines.next_line().await {
            line.push('\n');
            let _ = crate::logfile::Writer.write_all(line.as_bytes());
            line.pop();
            let mut kept = kept.lock().unwrap();
            if kept.len() == KEPT_LINES {
                kept.pop_front();
            }
            kept.push_back(line);
        }
    });
}

/// Keeps a kernel running: `next`, taken over from a previous executable with
/// `draining`, or a new one.
async fn supervise(
    mut kernel: Kernel,
    policy: Policy,
    mut next: Option<Proc>,
    mut draining: Vec<Proc>,
) -> Result<(), Failure> {
    let mut signals = Signals::new()?;
    imp::ready();
    let mut restarts = Restarts::new(policy);
    let before = read_status(&kernel.relaunch.paths.state_dir);
    let mut reporter = Reporter {
        path: kernel.relaunch.paths.state_dir.join(STATUS_FILE),
        status: before
            .clone()
            .filter(|s| s.pid == std::process::id())
            .unwrap_or_default(),
        keeper: kernel.keeper.clone(),
    };
    reporter.status.pid = std::process::id();
    reporter.status.unit.clone_from(&kernel.keeper.unit);
    #[cfg(windows)]
    let _owner = imp::own_network(&kernel.relaunch.paths.state_dir)?;
    let place = Rendezvous::new(&kernel.relaunch.paths.runtime_dir);
    if next.is_none() {
        info!(
            "supervisor: starting the kernel: config {}, checking every {} s",
            kernel.relaunch.config.display(),
            policy.check_interval.as_secs()
        );
        // The previous supervisor may have died, and its kernel with it.
        if let Some(before) = before {
            imp::end_orphan(&before, &kernel.exe);
        }
        restore_network(&kernel.relaunch.paths.state_dir).await;
    }
    loop {
        let started = Instant::now();
        let adopted = next.is_some();
        let mut proc = match next.take() {
            Some(proc) => proc,
            None => match kernel.spawn() {
                Ok(proc) => proc,
                Err(e) => {
                    let reason = format!("cannot start the kernel: {e}");
                    error!("supervisor: {reason}");
                    reporter.status.reason = Some(reason.clone());
                    reporter.set("stopped", None);
                    return Err(Failure::new(reason));
                }
            },
        };
        restarts.started(started);
        reporter.set(if adopted { "running" } else { "starting" }, Some(proc.pid));
        let outcome = watch::watch(
            &mut proc,
            &mut draining,
            &mut kernel,
            place.as_ref(),
            &policy,
            &mut signals,
            &mut reporter,
            adopted,
        )
        .await;
        // The watchdog also covers system cleanup and saving state. Keep
        // its old 15 s allowance even with the shorter default flow grace.
        let shutdown = Duration::from_secs((kernel.relaunch.shutdown_timeout + 5).max(15));
        let reason = match outcome {
            Outcome::Stop => {
                info!("supervisor: stopping the kernel");
                // Stopping can take a while, and until it is over the kernel
                // may put the rules back.
                kernel.keeper.lift();
                let for_good = kernel.is_abandoned();
                proc.finish(shutdown, for_good, &mut signals).await;
                stop_all(&mut draining, shutdown).await;
                kernel.keeper.lift();
                restore_network(&kernel.relaunch.paths.state_dir).await;
                reporter.status.reason = Some("the supervisor was stopped".into());
                reporter.set("stopped", None);
                return Ok(());
            }
            Outcome::Restart(binary) => {
                info!("supervisor: restarting on {}", binary.display());
                proc.stop(shutdown).await;
                stop_all(&mut draining, shutdown).await;
                restore_network(&kernel.relaunch.paths.state_dir).await;
                reporter.set("restarting", None);
                // The new supervisor binds the socket anew.
                #[cfg(unix)]
                imp::restart(&binary, &kernel.keeper);
                // Still here: this supervisor starts the kernel from it.
                kernel.exe = binary;
                continue;
            }
            Outcome::Exited(status) => exit_reason(status, &proc.kept.lock().unwrap()),
            Outcome::Hung(why) => {
                proc.kill();
                let _ = proc.wait().await;
                format!("the kernel hung and was killed: {why}")
            }
        };
        warn!("supervisor: {reason}");
        // Kernels still finishing their flows after an upgrade hold the
        // TUN interface and the journal: the network can only be restored
        // without them.
        stop_all(&mut draining, shutdown).await;
        restore_network(&kernel.relaunch.paths.state_dir).await;
        reporter.status.last_failure = Some(FailureRecord {
            at_ms: now_ms(),
            reason: reason.clone(),
        });
        let decision = restarts.failed(Instant::now());
        reporter.status.failures = restarts.failures();
        match decision {
            Decision::Restart(delay) => {
                info!(
                    "supervisor: restarting in {} ms ({} failures in a row)",
                    delay.as_millis(),
                    restarts.failures()
                );
                reporter.set("restarting", None);
                let signal = imp::idle(
                    Some(delay),
                    place.as_ref(),
                    &kernel,
                    &mut signals,
                    &reporter,
                )
                .await;
                if let Some(Sig::Int | Sig::Term) = signal {
                    kernel.keeper.lift();
                    reporter.status.reason = Some("the supervisor was stopped".into());
                    reporter.set("stopped", None);
                    return Ok(());
                }
            }
            Decision::GiveUp => {
                let why = format!(
                    "gave up after {} failures in a row; last: {reason}",
                    restarts.failures()
                );
                error!(
                    "supervisor: {why}; {}; {}",
                    if kernel.keeper.blocks() {
                        "traffic is refused until the service stops (block_when_down)"
                    } else {
                        "the network is restored"
                    },
                    imp::RETRY
                );
                reporter.status.reason = Some(why);
                reporter.set("stopped", None);
                match imp::idle(None, place.as_ref(), &kernel, &mut signals, &reporter).await {
                    Some(Sig::Int | Sig::Term) => {
                        kernel.keeper.lift();
                        reporter.tell_blocked();
                        return Ok(());
                    }
                    Some(Sig::Hup) | None => {
                        info!("supervisor: SIGHUP: trying again");
                        restarts.reset();
                        reporter.status.failures = 0;
                    }
                }
            }
        }
        reporter.status.restarts += 1;
    }
}

/// Stops the kernels still finishing their flows.
async fn stop_all(draining: &mut Vec<Proc>, limit: Duration) {
    for mut proc in draining.drain(..) {
        proc.stop(limit).await;
    }
}

/// Explains an exit: the status, and the kernel's own explanation when it
/// gave one (the last `rivulet: ` line it printed, or else its last error
/// entry).
fn exit_reason(status: ExitStatus, lines: &VecDeque<String>) -> String {
    let said = status.code().and_then(|_| {
        lines
            .iter()
            .rev()
            .find(|l| l.starts_with("rivulet: "))
            .or_else(|| lines.iter().rev().find(|l| l.contains(" ERROR ")))
    });
    match said {
        Some(line) => format!("the kernel exited ({status}): {line}"),
        None => format!("the kernel exited ({status})"),
    }
}

/// Calls `daemon.info` on a new connection, within `limit`.
async fn check(socket: &Path, limit: Duration) -> Result<(), String> {
    let call = async {
        let mut client = Client::connect(socket).await.map_err(|e| e.to_string())?;
        client
            .call::<DaemonInfoMethod>(&Empty {})
            .await
            .map(drop)
            .map_err(|e| e.to_string())
    };
    match timeout(limit, call).await {
        Ok(result) => result,
        Err(_) => Err("timed out".into()),
    }
}

/// Reverts what a dead kernel left in the system network, from the change
/// journal in `state_dir`. The journal stays locked for a moment after the
/// kernel's death, so a busy journal is tried again briefly.
async fn restore_network(state_dir: &Path) {
    for _ in 0..50 {
        let dir = state_dir.to_path_buf();
        let result = tokio::task::spawn_blocking(move || rivulet_tun::cleanup(&dir)).await;
        match result {
            Ok(Ok(report)) => {
                for warning in &report.warnings {
                    warn!("supervisor: {warning}");
                }
                for change in &report.reverted {
                    info!("supervisor: reverted {change}");
                }
                for failed in &report.failed {
                    if failed.user_away {
                        info!("supervisor: {} waits for its user", failed.change);
                        continue;
                    }
                    error!(
                        "supervisor: cannot revert {}: {}",
                        failed.change, failed.error
                    );
                }
                return;
            }
            Ok(Err(rivulet_tun::Error::JournalInUse(_))) => sleep(Duration::from_millis(100)).await,
            Ok(Err(e)) => {
                error!("supervisor: cannot restore the network: {e}");
                return;
            }
            Err(e) => {
                error!("supervisor: cannot restore the network: {e}");
                return;
            }
        }
    }
    error!("supervisor: the change journal stays in use; the network was not restored");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kernel(allow_console_user: bool) -> Kernel {
        let dir = PathBuf::from("/x");
        Kernel {
            exe: PathBuf::from("/bin/rivulet"),
            #[cfg(target_os = "macos")]
            apps: None,
            keeper: Arc::new(Keeper::none()),
            relaunch: Relaunch {
                config: dir.join("config.jsonc"),
                paths: Paths {
                    scope: crate::paths::Scope::System,
                    config_dir: dir.join("etc"),
                    config_file: dir.join("etc/config.jsonc"),
                    state_dir: dir.join("lib"),
                    cache_dir: dir.join("cache"),
                    runtime_dir: dir.join("run"),
                    socket: dir.join("run/control.sock"),
                },
                log_level: crate::args::LogLevel::Info,
                shutdown_timeout: 10,
                allow_console_user,
                ios_shape: false,
            },
        }
    }

    #[test]
    fn the_kernel_gets_the_supervisors_run_options() {
        let args = |k: Kernel| {
            k.args()
                .into_iter()
                .map(|a| a.into_string().unwrap())
                .collect::<Vec<_>>()
        };
        let plain = args(kernel(false));
        let config = Path::new("/x").join("config.jsonc");
        assert_eq!(&plain[8..11], ["run", "--config", config.to_str().unwrap()]);
        assert!(!plain.contains(&"--allow-console-user".to_string()));
        let at = plain.iter().position(|a| a == "--supervisor-pid").unwrap();
        assert_eq!(plain[at + 1], std::process::id().to_string());
        assert_eq!(args(kernel(true)).last().unwrap(), "--allow-console-user");
    }

    fn policy() -> Policy {
        Policy {
            check_interval: Duration::from_secs(20),
            hang_timeout: Duration::from_secs(10),
            start_timeout: Duration::from_secs(120),
            first_delay: Duration::from_secs(1),
            longest_delay: Duration::from_secs(60),
            max_restarts: 5,
            healthy_after: Duration::from_secs(60),
        }
    }

    #[test]
    fn restarts_back_off_and_give_up() {
        let start = Instant::now();
        let mut restarts = Restarts::new(policy());
        let mut delays = Vec::new();
        let mut now = start;
        loop {
            restarts.started(now);
            now += Duration::from_secs(2);
            match restarts.failed(now) {
                Decision::Restart(delay) => delays.push(delay.as_secs()),
                Decision::GiveUp => break,
            }
        }
        assert_eq!(delays, [1, 2, 4, 8, 16]);
        assert_eq!(restarts.failures(), 6);
        // SIGHUP starts a new count.
        restarts.reset();
        restarts.started(now);
        assert_eq!(
            restarts.failed(now),
            Decision::Restart(Duration::from_secs(1))
        );
    }

    #[test]
    fn a_healthy_run_starts_a_new_count() {
        let mut now = Instant::now();
        let mut restarts = Restarts::new(policy());
        for _ in 0..4 {
            restarts.started(now);
            restarts.failed(now);
        }
        assert_eq!(restarts.failures(), 4);
        restarts.started(now);
        now += Duration::from_secs(61);
        assert_eq!(
            restarts.failed(now),
            Decision::Restart(Duration::from_secs(1))
        );
        assert_eq!(restarts.failures(), 1);
    }

    #[test]
    fn delays_stop_growing() {
        let mut policy = policy();
        policy.max_restarts = 100;
        let now = Instant::now();
        let mut restarts = Restarts::new(policy);
        let mut last = Duration::ZERO;
        for _ in 0..40 {
            restarts.started(now);
            if let Decision::Restart(delay) = restarts.failed(now) {
                last = delay;
            }
        }
        assert_eq!(last, Duration::from_secs(60));
    }

    #[test]
    fn a_silent_kernel_hangs_once_it_answered_or_is_too_slow_to_start() {
        let p = policy();
        let silent = || Err("timed out".to_string());
        // Starting: silence is patience, up to the start timeout.
        assert_eq!(
            judge(&p, silent(), false, Duration::from_secs(30)),
            Probe::Waiting
        );
        assert!(matches!(
            judge(&p, silent(), false, Duration::from_secs(120)),
            Probe::Hung(why) if why.contains("120 s after starting")
        ));
        // Running: one check without an answer is a hang.
        assert!(matches!(
            judge(&p, silent(), true, Duration::from_secs(5)),
            Probe::Hung(why) if why.contains("within 10 s")
        ));
        assert_eq!(judge(&p, Ok(()), false, Duration::ZERO), Probe::Answered);
        assert_eq!(
            judge(&p, Ok(()), true, Duration::from_secs(500)),
            Probe::Answered
        );
    }

    #[cfg(unix)]
    #[test]
    fn an_exit_quotes_the_kernels_own_error() {
        use std::os::unix::process::ExitStatusExt;
        let lines: VecDeque<String> = [
            "2026-11-28T00:00:00Z  INFO rivulet 0.0.0 started",
            "2026-11-28T00:00:01Z ERROR control server failed: boom",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        let failed = ExitStatus::from_raw(1 << 8);
        assert_eq!(
            exit_reason(failed, &lines),
            "the kernel exited (exit status: 1): 2026-11-28T00:00:01Z ERROR control server failed: boom"
        );
        let mut startup = lines.clone();
        startup.push_back("rivulet: config.jsonc is invalid; not starting".into());
        assert!(
            exit_reason(failed, &startup)
                .ends_with("rivulet: config.jsonc is invalid; not starting")
        );
        // Killed by a signal: whatever it printed before is not why.
        let killed = ExitStatus::from_raw(9);
        assert_eq!(
            exit_reason(killed, &lines),
            "the kernel exited (signal: 9 (SIGKILL))"
        );
    }

    #[test]
    fn status_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let mut reporter = Reporter {
            path: dir.path().join(STATUS_FILE),
            status: Status {
                pid: 7,
                ..Status::default()
            },
            keeper: Arc::new(Keeper::none()),
        };
        reporter.status.last_failure = Some(FailureRecord {
            at_ms: 1,
            reason: "the kernel exited (signal: 9)".into(),
        });
        reporter.status.reason = Some("gave up".into());
        reporter.set("stopped", None);
        let read = read_status(dir.path()).unwrap();
        assert_eq!(read, reporter.status);
        assert_eq!(read.state, "stopped");
        reporter.set("running", Some(42));
        let read = read_status(dir.path()).unwrap();
        assert_eq!((read.kernel_pid, read.reason), (Some(42), None));
    }
}
