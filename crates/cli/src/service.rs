//! `rivulet service`: the system service that runs `rivulet supervise` as
//! root at boot. macOS: a launchd daemon in `/Library/LaunchDaemons`;
//! Linux: a systemd unit in `/etc/systemd/system`.
//!
//! The service runs the executable that installed it, with the directories in
//! effect for root written out in its arguments. Every `rivulet service`
//! command uses root's directories, also when run by another user (`status`),
//! unless they are overridden. The service manager keeps the supervisor
//! alive; the supervisor keeps the kernel alive ([`crate::supervise`]).
mod common;
mod settings;

use crate::{
    Context, Failure,
    args::ServiceAction,
    check, output, paths, print,
    supervise::{STATUS_FILE, read_status},
    with_reason,
};
use common::{
    Definition, Loaded, SERVICE_STOP_SECONDS, now_ms, remove, report_uninstall, status_text,
};
use rivulet_control::{ErrorCode, Reason, ReasonCode, RpcError};
use std::{
    fmt::Write as _,
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};

/// The systemd unit's name.
pub(crate) const NAME: &str = "rivulet";
/// The systemd unit's file.
pub(crate) const SYSTEMD_UNIT: &str = "/etc/systemd/system/rivulet.service";
/// The launchd label.
pub(crate) const LABEL: &str = "dev.rivulet.service";
/// The launchd label of services installed by earlier builds, in
/// `/Library/LaunchDaemons/rivulet.plist`: replaced on install, removed on
/// uninstall.
pub(crate) const OLD_LABEL: &str = "rivulet";
/// The macOS app. macOS names it when it says the service was added and in
/// System Settings; without it, it names the person or company that signed
/// the executable. macOS keeps the name it first found for a label, even
/// after an uninstall, so a definition must never go out without this.
const APP: &str = "dev.rivulet.Rivulet";
/// The launchd label of the service the macOS app registers
/// (`apps/macos/Support/dev.rivulet.Rivulet.daemon.plist`).
pub(crate) const APP_LABEL: &str = "dev.rivulet.Rivulet.daemon";
/// Where the service's program is copied, so a moved, deleted or rebuilt
/// executable does not affect it.
pub(crate) const PROGRAM: &str = "/usr/local/libexec/rivulet/rivulet";
/// Beside the kernel, in the app and in the service's directory: removes the
/// app's login item (`apps/macos/Support/LoginItem.swift`).
pub(crate) const LOGIN_ITEM: &str = "login-item";
/// Where the platform keeps the service.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Manager {
    Launchd,
    Systemd,
}
impl Manager {
    fn current() -> Self {
        if cfg!(target_os = "macos") {
            Self::Launchd
        } else {
            Self::Systemd
        }
    }
    /// The service definition file.
    fn file(self) -> PathBuf {
        match self {
            Self::Launchd => PathBuf::from(format!("/Library/LaunchDaemons/{LABEL}.plist")),
            Self::Systemd => PathBuf::from(SYSTEMD_UNIT),
        }
    }
    /// The definition file of a service an earlier build installed.
    fn old_file(self) -> Option<PathBuf> {
        match self {
            Self::Launchd => Some(PathBuf::from(format!(
                "/Library/LaunchDaemons/{OLD_LABEL}.plist"
            ))),
            Self::Systemd => None,
        }
    }
    /// The directory of the service's log; systemd uses the journal.
    fn log_dir(self) -> Option<PathBuf> {
        match self {
            Self::Launchd => Some(PathBuf::from("/usr/local/var/log/rivulet")),
            Self::Systemd => None,
        }
    }
    fn log_file(self) -> Option<PathBuf> {
        self.log_dir().map(|dir| dir.join("rivulet.log"))
    }
    // An install over an older service must still hand over live flows.
    // The previous definition only differed by pinning the old default.
    fn same_definition(self, current: &str, wanted: &str) -> bool {
        let legacy = match self {
            Self::Launchd => "\t\t<string>--shutdown-timeout</string>\n\t\t<string>10</string>\n",
            Self::Systemd => " \"--shutdown-timeout\" \"10\"",
        };
        current == wanted || current.replacen(legacy, "", 1) == wanted
    }
    fn render(self, definition: &Definition) -> String {
        match self {
            Self::Launchd => launchd_plist(definition),
            Self::Systemd => systemd_unit(definition),
        }
    }
}

fn xml(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// The launchd job: started at boot and kept alive, as root. The
/// supervisor rotates its log file itself; launchd's standard error goes
/// to the same file, for whatever comes before the supervisor opens it.
/// The Mach service is where launchd keeps what [`crate::block`] needs.
pub(crate) fn launchd_plist(definition: &Definition) -> String {
    let mut arguments = format!(
        "\t\t<string>{}</string>\n",
        xml(&definition.exe.display().to_string())
    );
    for arg in definition.args() {
        let _ = writeln!(arguments, "\t\t<string>{}</string>", xml(&arg));
    }
    let log = definition
        .log_file
        .as_ref()
        .map_or_else(String::new, |log| {
            format!(
                "\t<key>StandardErrorPath</key>\n\t<string>{}</string>\n",
                xml(&log.display().to_string())
            )
        });
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>Label</key>
	<string>{LABEL}</string>
	<key>ProgramArguments</key>
	<array>
{arguments}	</array>
	<key>AssociatedBundleIdentifiers</key>
	<array>
		<string>{APP}</string>
	</array>
	<key>RunAtLoad</key>
	<true/>
	<key>KeepAlive</key>
	<true/>
	<key>ExitTimeOut</key>
	<integer>{exit}</integer>
	<key>MachServices</key>
	<dict>
		<key>{LABEL}.block</key>
		<true/>
	</dict>
	<key>EnvironmentVariables</key>
	<dict>
		<key>MallocSpaceEfficient</key>
		<string>1</string>
		<key>{store}</key>
		<string>{LABEL}.block</string>
	</dict>
{log}</dict>
</plist>
"#,
        exit = SERVICE_STOP_SECONDS,
        store = crate::block::STORE,
    )
}

/// A word of a systemd command line: quoted, with `\`, `"`, `%` and `$`
/// escaped.
fn systemd_word(word: &str) -> String {
    let escaped = word
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('%', "%%")
        .replace('$', "$$");
    format!("\"{escaped}\"")
}

/// The systemd unit: started at boot (without waiting for the network to
/// be online) and restarted whenever it exits, as root. SIGTERM goes to
/// the supervisor only, which stops the kernel itself. systemd keeps one
/// descriptor for it while the service is up ([`crate::block`]).
pub(crate) fn systemd_unit(definition: &Definition) -> String {
    let command: Vec<String> = std::iter::once(definition.exe.display().to_string())
        .chain(definition.args())
        .map(|w| systemd_word(&w))
        .collect();
    format!(
        "[Unit]
Description=Rivulet proxy core
After=network.target

[Service]
Type=simple
ExecStart={}
Environment={}=1
FileDescriptorStoreMax=1
NotifyAccess=main
Restart=always
RestartSec=5
KillMode=mixed
TimeoutStopSec={}

[Install]
WantedBy=multi-user.target
",
        command.join(" "),
        crate::block::STORE,
        SERVICE_STOP_SECONDS
    )
}

pub(crate) fn run(ctx: &Context, action: ServiceAction) -> Result<(), Failure> {
    let manager = Manager::current();
    let (result, reason): (_, fn() -> Reason) = match action {
        ServiceAction::Install {
            config,
            device_settings,
            download,
            name,
            restart,
            allow_console_user,
        } => (
            install(
                ctx,
                manager,
                config,
                (device_settings, download, name),
                restart,
                allow_console_user,
            ),
            Reason::service_install_failed,
        ),
        ServiceAction::Uninstall { purge } => (
            uninstall(ctx, manager, purge),
            Reason::service_uninstall_failed,
        ),
        ServiceAction::Status => (status(ctx, manager), Reason::service_status_failed),
    };
    with_reason(result, reason)
}

fn need_root() -> Result<(), Failure> {
    if paths::is_root() {
        Ok(())
    } else {
        Err(Failure::from_rpc(
            RpcError::new(
                ErrorCode::Forbidden,
                "installing and removing the service needs root; run it with sudo",
            )
            .with_reason(Reason::service_permission_denied()),
        ))
    }
}

/// Runs a service manager command; a failure carries its output.
fn manage(program: &str, args: &[&str]) -> Result<(), Failure> {
    let output = Command::new(program)
        .args(args)
        .output()
        .map_err(|e| Failure::new(format!("cannot run {program}: {e}")))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(Failure::new(format!(
            "{program} {} failed ({}): {}",
            args.join(" "),
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        )))
    }
}

/// launchd's view of the job `label`.
fn launchd_loaded(label: &str) -> Loaded {
    let Ok(output) = Command::new("launchctl")
        .args(["print", &format!("system/{label}")])
        .output()
    else {
        return Loaded::default();
    };
    if !output.status.success() {
        return Loaded::default();
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let field = |name: &str| {
        text.lines().find_map(|line| {
            let (key, value) = line.trim().split_once(" = ")?;
            (key == name).then(|| value.trim().to_string())
        })
    };
    Loaded {
        loaded: true,
        state: field("state"),
        pid: field("pid").and_then(|p| p.parse().ok()),
    }
}

fn loaded(manager: Manager) -> Loaded {
    match manager {
        Manager::Launchd => launchd_loaded(LABEL),
        Manager::Systemd => {
            let Ok(output) = Command::new("systemctl")
                .args([
                    "show",
                    &format!("{NAME}.service"),
                    "--property=LoadState,ActiveState,SubState,MainPID",
                ])
                .output()
            else {
                return Loaded::default();
            };
            let text = String::from_utf8_lossy(&output.stdout);
            let field = |name: &str| {
                text.lines().find_map(|line| {
                    let (key, value) = line.split_once('=')?;
                    (key == name).then(|| value.to_string())
                })
            };
            let load = field("LoadState");
            if !output.status.success() || load.as_deref() != Some("loaded") {
                return Loaded::default();
            }
            Loaded {
                loaded: true,
                state: match (field("ActiveState"), field("SubState")) {
                    (Some(active), Some(sub)) => Some(format!("{active} ({sub})")),
                    (active, _) => active,
                },
                pid: field("MainPID")
                    .and_then(|p| p.parse().ok())
                    .filter(|p| *p != 0),
            }
        }
    }
}

/// Stops the service and makes the manager forget it; waits until it is
/// gone.
fn unload(manager: Manager) -> Result<(), Failure> {
    match manager {
        Manager::Launchd => launchd_unload(LABEL),
        Manager::Systemd => {
            let unit = format!("{NAME}.service");
            if manager.file().exists() {
                manage("systemctl", &["disable", "--now", &unit])?;
            }
            let _ = manage("systemctl", &["reset-failed", &unit]);
            Ok(())
        }
    }
}

/// Stops the launchd job `label` and waits until launchd forgot it.
fn launchd_unload(label: &str) -> Result<(), Failure> {
    if !launchd_loaded(label).loaded {
        return Ok(());
    }
    // Returns before the job has exited when it takes a while.
    let _ = manage("launchctl", &["bootout", &format!("system/{label}")]);
    let deadline = Instant::now() + Duration::from_secs(SERVICE_STOP_SECONDS + 5);
    while launchd_loaded(label).loaded {
        if Instant::now() > deadline {
            return Err(Failure::new(format!(
                "launchd did not stop the service {label}"
            )));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(())
}

/// Whether a service an earlier build installed under the old label is
/// there.
fn old_service(manager: Manager) -> bool {
    manager
        .old_file()
        .is_some_and(|file| file.exists() || launchd_loaded(OLD_LABEL).loaded)
}

/// Stops and removes a service an earlier build installed under the old
/// label; adds its definition file to `removed`.
fn remove_old_service(manager: Manager, removed: &mut Vec<String>) -> Result<(), Failure> {
    let Some(file) = manager.old_file() else {
        return Ok(());
    };
    launchd_unload(OLD_LABEL)?;
    remove(&file, removed)
}

/// Whether launchd runs the app's service.
fn app_service_loaded(manager: Manager) -> bool {
    manager == Manager::Launchd
        && Command::new("launchctl")
            .args(["print", &format!("system/{APP_LABEL}")])
            .output()
            .is_ok_and(|o| o.status.success())
}

/// Refuses to install beside the service the macOS app manages: both would
/// use the same control socket, system directories and TUN.
fn refuse_beside_app(app_service: bool) -> Result<(), Failure> {
    if app_service {
        Err(Failure::from_rpc(
            RpcError::new(
                ErrorCode::Internal,
                format!(
                    "the Rivulet app runs the service ({APP_LABEL}); turn it off in the app first"
                ),
            )
            .with_reason(Reason::service_app_managed(APP_LABEL.into())),
        ))
    } else {
        Ok(())
    }
}

/// Refuses a configuration file the root kernel would rewrite in a directory
/// someone else could replace.
fn refuse_unsafe_config_dir(config: &Path, usual: &Path) -> Result<(), Failure> {
    let file = config
        .canonicalize()
        .map_err(|e| Failure::new(format!("cannot resolve {}: {e}", config.display())))?;
    let dir = file.parent().unwrap_or(Path::new("/"));
    match rivulet_engine::unsafe_config_dir(dir) {
        Ok(None) => Ok(()),
        Ok(Some(unsafe_dir)) => Err(Failure::new(format!(
            "refusing {}: {}; keep the configuration in a directory that root owns and \
             only root can write, all the way up (the service's usual one is {})",
            file.display(),
            rivulet_engine::unsafe_dir_reason(&unsafe_dir),
            usual.display(),
        ))),
        Err(e) => Err(Failure::new(format!("cannot check {}: {e}", dir.display()))),
    }
}

fn install(
    ctx: &Context,
    manager: Manager,
    config: Option<PathBuf>,
    (device_settings, download, name): (Option<PathBuf>, Option<PathBuf>, Option<String>),
    restart: bool,
    allow_console_user: bool,
) -> Result<(), Failure> {
    need_root()?;
    refuse_beside_app(app_service_loaded(manager))?;
    let paths = ctx.system_paths()?;
    rivulet_engine::check_state_dir(&paths.state_dir).map_err(|e| Failure::new(e.to_string()))?;
    let import_device = config.is_some() && manager == Manager::Launchd;
    if (device_settings.is_some() || download.is_some()) && !import_device {
        return Err(Failure::new(
            "--device-settings and --download are available for macOS service installation",
        ));
    }
    let config = match config {
        Some(file) => file,
        None => paths.config_file.clone(),
    };
    let config = std::path::absolute(&config)
        .map_err(|e| Failure::new(format!("cannot resolve {}: {e}", config.display())))?;
    refuse_unsafe_config_dir(&config, &paths.config_dir)?;
    let exe = std::env::current_exe()
        .and_then(|e| e.canonicalize())
        .map_err(|e| Failure::new(format!("cannot find the rivulet executable: {e}")))?;
    let program = PathBuf::from(PROGRAM);
    let definition = Definition {
        exe: program,
        config,
        config_dir: paths.config_dir.clone(),
        state_dir: paths.state_dir.clone(),
        cache_dir: paths.cache_dir.clone(),
        runtime_dir: paths.runtime_dir.clone(),
        allow_console_user,
        log_file: manager.log_file(),
    };
    let file = manager.file();
    let text = manager.render(&definition);
    // The same service already runs: only the program is new.
    let same = std::fs::read_to_string(&file)
        .is_ok_and(|current| manager.same_definition(&current, &text));
    let running = loaded(manager).pid.is_some();
    let handover = same && running && !restart;
    let source = if import_device && !handover {
        settings::source(device_settings.as_deref())?
    } else {
        None
    };
    let current = settings::existing(&paths.state_dir)?;
    let checked_device = current.as_deref().or(source.as_deref());
    check::validate(&definition.config, checked_device)?;
    copy_program(&exe, &definition.exe)?;
    #[cfg(target_os = "macos")]
    if let app = exe.with_file_name(LOGIN_ITEM)
        && app.is_file()
    {
        copy_program(&app, &definition.exe.with_file_name(LOGIN_ITEM))?;
    }
    #[cfg(target_os = "macos")]
    crate::apps::installed(
        &paths.state_dir,
        &exe,
        file.exists() || old_service(manager),
    )
    .map_err(|e| Failure::new(format!("cannot remember the app: {e}")))?;
    let log = definition.log_file.as_ref().map_or_else(
        || format!("sudo journalctl -u {NAME} -n 50"),
        |path| format!("sudo tail -n 50 {}", path.display()),
    );
    let startup = |e: Failure| {
        Failure::new(format!(
            "service startup failed: {}. Check the log: {log}",
            e.message().unwrap_or("unknown error")
        ))
    };
    if handover {
        return upgrade_running(ctx, &paths, &definition, &log);
    }
    // A running service is replaced: stop it first, also one under the
    // old label.
    let mut retired = Vec::new();
    remove_old_service(manager, &mut retired)?;
    unload(manager)?;
    let device_result = source
        .as_deref()
        .map(|s| settings::install(&paths.state_dir, s))
        .transpose()?;
    let mut warnings = Vec::new();
    if import_device && (current.is_some() || device_result.is_some()) {
        let effective = settings::existing(&paths.state_dir)?;
        if effective.as_deref() != checked_device {
            check::validate(&definition.config, effective.as_deref())?;
        }
        warnings = rivulet_engine::convert_service_profiles(
            &definition.config,
            &paths.state_dir,
            &crate::registry(),
        )
        .map_err(|e| Failure::new(format!("cannot prepare service profiles: {e}")))?;
    }
    // Without it the service downloads it again.
    let kept = download.map(|file| match keep_download(&definition, &file) {
        Ok(()) => "kept".to_owned(),
        Err(why) => format!("not kept: {why}"),
    });
    let named = name.and_then(|name| definition.call_config(name));
    if let Some(dir) = manager.log_dir() {
        std::fs::create_dir_all(&dir)
            .map_err(|e| Failure::new(format!("cannot create {}: {e}", dir.display())))?;
    }
    write_file(&file, &text)?;
    match manager {
        Manager::Launchd => {
            let _ = manage("launchctl", &["enable", &format!("system/{LABEL}")]);
            manage(
                "launchctl",
                &["bootstrap", "system", &file.display().to_string()],
            )
            .map_err(startup)?;
        }
        Manager::Systemd => {
            let unit = format!("{NAME}.service");
            manage("systemctl", &["daemon-reload"])?;
            manage("systemctl", &["enable", &unit])?;
            manage("systemctl", &["restart", &unit]).map_err(startup)?;
        }
    }
    common::wait_for_kernel(env!("CARGO_PKG_VERSION"), &paths.socket, |pid| {
        read_status(&paths.state_dir).is_some_and(|s| s.kernel_pid == Some(pid))
    })
    .map_err(|e| {
        let stopped = read_status(&paths.state_dir)
            .and_then(|s| s.reason.or_else(|| s.last_failure.map(|f| f.reason)));
        startup(Failure::new(stopped.map_or_else(
            || e.to_string(),
            |reason| format!("{e}: {reason}"),
        )))
    })?;
    let mut text = String::new();
    if let Some(status) = device_result {
        let _ = writeln!(text, "device settings: {}", status.replace('_', " "));
    }
    if let Some(kept) = &kept {
        let _ = writeln!(text, "download: {kept}");
    }
    if let Some(name) = &named {
        let _ = writeln!(text, "configuration: {name}");
    }
    for warning in &warnings {
        let _ = writeln!(text, "{warning}");
    }
    for old in &retired {
        let _ = writeln!(text, "replaced {old} (the old label {OLD_LABEL})");
    }
    let _ = write!(
        text,
        "installed {}\nruns {} supervise --config {}\n",
        file.display(),
        definition.exe.display(),
        definition.config.display()
    );
    match &definition.log_file {
        Some(log) => {
            let _ = writeln!(
                text,
                "log: {} (rotated at {} MiB, {} old copies kept)",
                log.display(),
                crate::args::LOG_MAX_SIZE >> 20,
                crate::args::LOG_KEEP
            );
        }
        None => {
            let _ = writeln!(text, "log: {log}");
        }
    }
    if ctx.json {
        print(&format!(
            "{}\n",
            serde_json::json!({"installed": file, "replaced": retired, "executable": definition.exe, "config": definition.config, "device_settings": device_result, "download": kept, "name": named, "warnings": warnings})
        ))
    } else {
        print(&text)
    }
}

/// Gives the service what was downloaded to make its configuration.
fn keep_download(definition: &Definition, file: &Path) -> Result<(), String> {
    let download = settings::file_text(file).map_err(|e| e.to_string())?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("cannot start the async runtime: {e}"))?;
    let kept = runtime.block_on(rivulet_engine::keep_download(
        &definition.config,
        &definition.state_dir,
        &definition.cache_dir,
        &crate::registry(),
        &download,
    ));
    match kept {
        Ok(true) => Ok(()),
        Ok(false) => Err("it is not of this configuration".into()),
        Err(e) => Err(e.to_string()),
    }
}

/// Copies `from` to `to` (mode 0755, owned by root) through a temporary
/// file, so the program a running service uses is replaced at once.
fn copy_program(from: &Path, to: &Path) -> Result<(), Failure> {
    use std::os::unix::fs::PermissionsExt;
    if from == to {
        return Ok(());
    }
    let dir = to.parent().expect("an absolute path");
    std::fs::create_dir_all(dir)
        .and_then(|()| std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o755)))
        .map_err(|e| Failure::new(format!("cannot create {}: {e}", dir.display())))?;
    let mut tmp = to.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    // macOS clones the file, keeping its owner: the copy must be root's.
    let copied = std::fs::copy(from, &tmp)
        .and_then(|_| std::os::unix::fs::chown(&tmp, Some(0), Some(0)))
        .and_then(|()| std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755)))
        .and_then(|()| std::fs::File::open(&tmp)?.sync_all())
        .and_then(|()| std::fs::rename(&tmp, to));
    if let Err(e) = copied {
        let _ = std::fs::remove_file(&tmp);
        return Err(Failure::new(format!(
            "cannot copy {} to {}: {e}",
            from.display(),
            to.display()
        )));
    }
    Ok(())
}

/// Upgrades the running service to the program just copied.
fn upgrade_running(
    ctx: &Context,
    paths: &paths::Paths,
    definition: &Definition,
    log: &str,
) -> Result<(), Failure> {
    use rivulet_control::ClientError;
    let socket = ctx.socket.as_deref().unwrap_or(&paths.socket);
    let result = common::request_handover(socket, &definition.exe);
    let installed = || {
        format!(
            "the new program is installed at {} and runs from the next restart \
             (`sudo rivulet service install --restart` restarts now). Check the log: {log}",
            definition.exe.display()
        )
    };
    match result {
        Ok(result) => {
            common::wait_for_kernel(env!("CARGO_PKG_VERSION"), socket, |pid| {
                pid == result.new_pid
            })
            .map_err(|e| Failure::new(format!("{e}. Check the log: {log}")))?;
            if ctx.json {
                return print(&format!(
                    "{}\n",
                    serde_json::json!({"upgraded": result, "executable": definition.exe})
                ));
            }
            print(&format!(
                "{}the service runs {} now\n",
                output::upgrade(&result),
                definition.exe.display()
            ))
        }
        Err(ClientError::Remote(error)) => {
            Err(Failure::from_rpc(upgrade_error(error, &installed())))
        }
        Err(e) => {
            let (code, reason) = match &e {
                ClientError::Io(io) if io.kind() == std::io::ErrorKind::PermissionDenied => {
                    (ErrorCode::Forbidden, Reason::service_permission_denied())
                }
                _ => (
                    ErrorCode::Internal,
                    Reason::service_unreachable(socket.display().to_string()),
                ),
            };
            Err(Failure::from_rpc(
                RpcError::new(
                    code,
                    format!(
                        "cannot reach the service on {}: {e}; {}",
                        socket.display(),
                        installed()
                    ),
                )
                .with_reason(reason),
            ))
        }
    }
}

fn upgrade_error(mut error: RpcError, installed: &str) -> RpcError {
    if error.code == ErrorCode::MethodNotFound as i32 {
        error.message =
            format!("the running service cannot upgrade itself (an older build); {installed}");
        return error.with_reason(Reason::service_upgrade_unsupported());
    }
    if matches!(
        error.reason_code,
        None | Some(
            ReasonCode::RpcInternal | ReasonCode::RpcUnsupported | ReasonCode::RpcForbidden
        )
    ) {
        let reason = match error.code {
            code if code == ErrorCode::Internal as i32 => legacy_handover_reason(&error.message)
                .unwrap_or_else(|| Reason::service_upgrade_failed("handover".into())),
            code if code == ErrorCode::Unsupported as i32 => Reason::service_upgrade_unsupported(),
            code if code == ErrorCode::Forbidden as i32 => Reason::service_permission_denied(),
            _ => Reason::service_upgrade_failed("handover".into()),
        };
        error = error.with_reason(reason);
    }
    error.message = format!(
        "the upgrade failed and the service goes on unchanged: {}; {installed}",
        error.message
    );
    error
}

/// Older kernels (including handover v1) only report this mismatch as text.
fn legacy_handover_reason(message: &str) -> Option<Reason> {
    let message = message
        .strip_prefix("the new executable (")?
        .strip_suffix(": they cannot hand over to each other; restart instead")?;
    let (new, rest) = message.split_once(") uses handover version ")?;
    let (new_version, running) = rest.split_once(", this one (")?;
    let (running, running_version) = running.rsplit_once(") version ")?;
    Some(Reason::service_handover_incompatible(
        running.into(),
        new.into(),
        running_version.parse().ok()?,
        new_version.parse().ok()?,
    ))
}

/// Writes `text` to `path` (mode 0644) through a temporary file, whole
/// after a power cut too: the system starts the service from it.
fn write_file(path: &Path, text: &str) -> Result<(), Failure> {
    use std::os::unix::fs::PermissionsExt;
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    std::fs::write(&tmp, text)
        .and_then(|()| std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o644)))
        .and_then(|()| std::fs::File::open(&tmp)?.sync_all())
        .and_then(|()| std::fs::rename(&tmp, path))
        .map_err(|e| Failure::new(format!("cannot write {}: {e}", path.display())))
}

/// How long the supervisor gets to take the first signal in before the next
/// one, which would otherwise arrive as the same.
const BETWEEN_SIGNALS: Duration = Duration::from_millis(200);

fn uninstall(ctx: &Context, manager: Manager, purge: bool) -> Result<(), Failure> {
    need_root()?;
    let paths = ctx.system_paths()?;
    let was_installed = manager.file().exists() || loaded(manager).loaded || old_service(manager);
    // The first of two signals to stop, `unload` sends the second: the kernel
    // does not wait for its open flows.
    if manager == Manager::Launchd && loaded(manager).loaded {
        let _ = manage(
            "launchctl",
            &["kill", "SIGTERM", &format!("system/{LABEL}")],
        );
        std::thread::sleep(BETWEEN_SIGNALS);
    }
    unload(manager)?;
    let mut removed = Vec::new();
    remove_old_service(manager, &mut removed)?;
    let report = remove_files(manager, &paths, &mut removed)?;
    if purge {
        remove(&paths.state_dir, &mut removed)?;
        remove(&paths.cache_dir, &mut removed)?;
    } else {
        remove(&paths.state_dir.join(STATUS_FILE), &mut removed)?;
    }
    report_uninstall(ctx.json, was_installed, &removed, &report)?;
    if !purge && !ctx.json && manager == Manager::Systemd {
        print(&kept_files(&paths, Path::new("/usr/local/bin/rivulet")))?;
    }
    Ok(())
}

/// A manual installation has two copies. Only the service copy was removed.
fn kept_files(paths: &paths::Paths, executable: &Path) -> String {
    let mut text = String::new();
    for (what, dir) in [
        ("configuration", &paths.config_dir),
        ("state and device settings", &paths.state_dir),
        ("cache", &paths.cache_dir),
    ] {
        if dir.exists() {
            let _ = writeln!(text, "kept {what}: {}", dir.display());
        }
    }
    if executable.is_file() {
        let path = executable.display();
        let _ = writeln!(
            text,
            "kept command: {path}\nTo remove the command: sudo rm {path}"
        );
    }
    text
}

/// Undoes what is left in the network and removes the files of a service that
/// is stopped. The network comes first and the definition next: whatever is
/// cut short, no service comes back at the next boot to a network it left.
fn remove_files(
    manager: Manager,
    paths: &paths::Paths,
    removed: &mut Vec<String>,
) -> Result<rivulet_tun::CleanupReport, Failure> {
    // The supervisor restores the network when it stops; a crash may still
    // have left changes behind.
    let report = rivulet_tun::cleanup(&paths.state_dir)
        .map_err(|e| Failure::new(format!("cannot restore the network: {e}")))?;
    crate::block::lift(&paths.runtime_dir, None)?;
    remove(&manager.file(), removed)?;
    if manager == Manager::Systemd && !removed.is_empty() {
        manage("systemctl", &["daemon-reload"])?;
    }
    if let Some(dir) = manager.log_dir() {
        remove(&dir, removed)?;
    }
    if let Some(dir) = Path::new(PROGRAM).parent() {
        remove(dir, removed)?;
    }
    remove(&paths.runtime_dir, removed)?;
    #[cfg(target_os = "macos")]
    crate::apps::forget(&paths.state_dir)
        .map_err(|e| Failure::new(format!("cannot forget the apps: {e}")))?;
    Ok(report)
}

/// Uninstalls the service from within, its kernel stopped, when the last app
/// it belonged to is gone ([`crate::apps`]). Cut short, launchd starts the
/// supervisor again, which comes to the same end.
#[cfg(target_os = "macos")]
pub(crate) fn uninstall_abandoned(paths: &paths::Paths) -> Result<(), Failure> {
    /// What the app's switch makes (`CommandLink.swift`): this link leads to
    /// one in the user's Library, that one to the kernel in the app.
    const COMMAND: &str = "/usr/local/bin/rivulet";
    // Before anything that takes a while.
    rivulet_tun::cleanup(&paths.state_dir)
        .map_err(|e| Failure::new(format!("cannot restore the network: {e}")))?;
    remove_login_item();
    let mut removed = Vec::new();
    remove_files(Manager::Launchd, paths, &mut removed)?;
    let command = Path::new(COMMAND);
    if !command.exists()
        && std::fs::read_link(command)
            .is_ok_and(|to| to.ends_with("Library/Application Support/Rivulet/rivulet"))
    {
        remove(command, &mut removed)?;
    }
    // Ends this process too.
    manage("launchctl", &["bootout", &format!("system/{LABEL}")])
}

/// Takes back the login item of the app that is gone: the system would list
/// it for good, without its icon. Whatever keeps this from working is no
/// reason to stay.
#[cfg(target_os = "macos")]
fn remove_login_item() {
    const TAKES_AT_MOST: Duration = Duration::from_secs(10);
    let tool = Path::new(PROGRAM).with_file_name(LOGIN_ITEM);
    // Without a user logged in there is no session to ask in.
    let Some(user) = rivulet_control::console_user().filter(|_| tool.is_file()) else {
        return;
    };
    let run = Command::new("/bin/launchctl")
        .args(["asuser", &user.to_string(), "/usr/bin/sudo", "-u"])
        .args([&format!("#{user}"), "-H"])
        .arg(tool)
        .stdin(std::process::Stdio::null())
        .spawn();
    let mut run = match run {
        Ok(run) => run,
        Err(e) => return tracing::warn!("cannot remove the login item: {e}"),
    };
    let until = Instant::now() + TAKES_AT_MOST;
    loop {
        match run.try_wait() {
            Ok(None) if Instant::now() < until => {
                std::thread::sleep(Duration::from_millis(50));
            }
            Ok(Some(status)) if status.success() => {
                return tracing::info!("removed the login item");
            }
            other => {
                let _ = run.kill();
                return tracing::warn!("cannot remove the login item: {other:?}");
            }
        }
    }
}

fn status(ctx: &Context, manager: Manager) -> Result<(), Failure> {
    let paths = ctx.system_paths()?;
    let file = manager.file();
    let installed = file.exists();
    let loaded = loaded(manager);
    let supervisor = read_status(&paths.state_dir);
    let blocked = crate::block::blocked(&paths.runtime_dir);
    let app = app_service_loaded(manager);
    let old = old_service(manager);
    let absent = !installed && !loaded.loaded && !app && !old && supervisor.is_none();
    if ctx.json {
        let mut report = serde_json::json!({
            "installed": installed,
            "file": file,
            "manager": loaded,
            "app_service": app,
            "old_label": old,
            "supervisor": supervisor,
            "blocked": blocked,
        });
        if absent {
            report["reason"] = serde_json::json!(Reason::service_not_installed());
        }
        return print(&format!("{report}\n"));
    }
    let mut text = status_text(&file, installed, &loaded, supervisor.as_ref(), now_ms());
    if let Some(blocked) = &blocked {
        let since = output::ago(blocked.since_ms, now_ms());
        let _ = writeln!(text, "network: {}, since {since}", blocked.text());
    }
    if app {
        let _ = writeln!(text, "the Rivulet app runs the service ({APP_LABEL})");
    }
    if old {
        let _ = writeln!(
            text,
            "a service from an earlier build is installed under the old label {OLD_LABEL}; \
             `sudo rivulet service install` replaces it"
        );
    }
    print(&text)?;
    // Nothing to show is a failure; a supervisor run by hand is not.
    if installed || app || old || supervisor.is_some() {
        Ok(())
    } else {
        Err(Failure::silent())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::supervise::Status;

    #[test]
    fn uninstall_reports_only_files_that_remain() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rivulet");
        let paths = paths::Paths {
            scope: paths::Scope::System,
            config_dir: dir.path().to_path_buf(),
            config_file: dir.path().join("config.jsonc"),
            state_dir: dir.path().join("state"),
            cache_dir: dir.path().join("cache"),
            runtime_dir: dir.path().join("run"),
            socket: dir.path().join("control"),
        };
        let text = kept_files(&paths, &path);
        assert!(
            text.contains("kept configuration")
                && !text.contains("sudo rm")
                && !text.contains("cache")
        );
        std::fs::write(&path, "executable").unwrap();
        assert!(kept_files(&paths, &path).contains(&format!("sudo rm {}", path.display())));
    }

    #[test]
    fn install_refuses_beside_the_apps_service() {
        assert!(refuse_beside_app(false).is_ok());
        let failure = refuse_beside_app(true).unwrap_err();
        let e = failure.message().unwrap();
        assert!(e.contains("turn it off in the app first"), "{e}");
        assert!(e.contains(APP_LABEL));
    }

    #[test]
    fn old_daemon_handover_error_keeps_versions_in_service_install_json() {
        let mut legacy = RpcError::new(
            ErrorCode::Internal,
            "the new executable (new-build) uses handover version 2, this one (old-build) version 1: they cannot hand over to each other; restart instead",
        );
        legacy.reason_code = None;
        legacy.params = None;
        let error = upgrade_error(legacy, "installed");
        assert_eq!(
            error.reason_code,
            Some(ReasonCode::ServiceHandoverIncompatible)
        );
        assert_eq!(
            serde_json::json!(error.params),
            serde_json::json!({
                "running": "old-build",
                "new": "new-build",
                "running_handover_version": 1,
                "new_handover_version": 2,
            })
        );
        assert!(error.message.contains("restart instead; installed"));
    }

    fn definition() -> Definition {
        Definition {
            exe: "/usr/local/bin/rivulet".into(),
            config: "/usr/local/etc/rivulet/my config & more.jsonc".into(),
            config_dir: "/usr/local/etc/rivulet".into(),
            state_dir: "/usr/local/var/lib/rivulet".into(),
            cache_dir: "/usr/local/var/cache/rivulet".into(),
            runtime_dir: "/var/run/rivulet".into(),
            allow_console_user: false,
            log_file: None,
        }
    }

    #[test]
    fn the_console_user_flag_reaches_the_supervisor() {
        assert!(
            !definition()
                .args()
                .contains(&"--allow-console-user".to_string())
        );
        let d = Definition {
            allow_console_user: true,
            ..definition()
        };
        assert_eq!(
            d.args().last().map(String::as_str),
            Some("--allow-console-user")
        );
    }

    #[test]
    fn updating_the_default_grace_does_not_restart_a_running_service() {
        for (manager, config, old_timeout) in [
            (
                Manager::Launchd,
                "<string>/usr/local/etc/rivulet/my config &amp; more.jsonc</string>",
                "\n\t\t<string>--shutdown-timeout</string>\n\t\t<string>10</string>",
            ),
            (
                Manager::Systemd,
                "\"/usr/local/etc/rivulet/my config & more.jsonc\"",
                " \"--shutdown-timeout\" \"10\"",
            ),
        ] {
            let wanted = manager.render(&definition());
            let old = wanted.replacen(config, &format!("{config}{old_timeout}"), 1);
            assert_ne!(old, wanted);
            assert!(manager.same_definition(&old, &wanted));
            assert!(!manager.same_definition(&old.replace("my config", "other"), &wanted));
        }
    }

    #[test]
    fn the_launchd_job_runs_the_supervisor_at_boot() {
        let plist = launchd_plist(&Definition {
            log_file: Some("/usr/local/var/log/rivulet/rivulet.log".into()),
            ..definition()
        });
        assert!(plist.contains("<key>Label</key>\n\t<string>dev.rivulet.service</string>"));
        assert!(plist.contains(
            "\t\t<string>/usr/local/bin/rivulet</string>\n\t\t<string>--config-dir</string>"
        ));
        assert!(plist.contains("<string>supervise</string>\n\t\t<string>--config</string>\n\t\t<string>/usr/local/etc/rivulet/my config &amp; more.jsonc</string>"));
        assert!(plist.contains("<key>RunAtLoad</key>\n\t<true/>"));
        assert!(plist.contains("<key>MallocSpaceEfficient</key>\n\t\t<string>1</string>"));
        assert!(plist.contains("<key>KeepAlive</key>\n\t<true/>"));
        assert!(plist.contains("<key>ExitTimeOut</key>\n\t<integer>20</integer>"));
        assert!(plist.contains("<string>--log-file</string>\n\t\t<string>/usr/local/var/log/rivulet/rivulet.log</string>\n\t</array>"));
        assert!(plist.contains("<key>StandardErrorPath</key>\n\t<string>/usr/local/var/log/rivulet/rivulet.log</string>"));
        assert!(!plist.contains("StandardOutPath"));
        assert!(
            !plist.contains("AbandonProcessGroup"),
            "the kernel stops with the job"
        );
        assert!(plist.contains("<string>dev.rivulet.Rivulet</string>"));
    }

    #[test]
    fn the_systemd_unit_runs_the_supervisor_at_boot() {
        let mut d = definition();
        d.config = "/etc/rivulet/100%$\"x\".jsonc".into();
        let unit = systemd_unit(&d);
        assert!(unit.contains(
            "ExecStart=\"/usr/local/bin/rivulet\" \"--config-dir\" \"/usr/local/etc/rivulet\""
        ));
        assert!(
            unit.contains("\"supervise\" \"--config\" \"/etc/rivulet/100%%$$\\\"x\\\".jsonc\"")
        );
        for line in [
            "Restart=always",
            "KillMode=mixed",
            "TimeoutStopSec=20",
            "Environment=RIVULET_FD_STORE=1",
            "FileDescriptorStoreMax=1",
            "NotifyAccess=main",
            "WantedBy=multi-user.target",
        ] {
            assert!(unit.lines().any(|l| l == line), "{line} in\n{unit}");
        }
        assert!(
            !unit.contains("network-online"),
            "boot does not wait for the network"
        );
    }

    #[test]
    fn status_explains_a_supervisor_that_gave_up() {
        let status = Status {
            pid: 10,
            state: "stopped".into(),
            since_ms: 1_000,
            kernel_pid: None,
            restarts: 5,
            failures: 6,
            last_failure: Some(crate::supervise::FailureRecord {
                at_ms: 2_000,
                reason: "the kernel exited (exit status: 1): rivulet: invalid".into(),
            }),
            unit: None,
            reason: Some("gave up after 6 failures in a row".into()),
        };
        let loaded = Loaded {
            loaded: true,
            state: Some("running".into()),
            pid: Some(10),
        };
        let text = status_text(Path::new("/x.plist"), true, &loaded, Some(&status), 62_000);
        assert_eq!(
            text,
            "service: installed (/x.plist)\n\
             manager: running, supervisor pid 10\n\
             supervisor: stopped since 1m ago, 5 restarts\n\
             stopped: gave up after 6 failures in a row\n\
             last failure 1m ago: the kernel exited (exit status: 1): rivulet: invalid\n"
        );
        let text = status_text(Path::new("/x.plist"), false, &Loaded::default(), None, 0);
        assert_eq!(text, "service: not installed\nmanager: not loaded\n");
    }
}
