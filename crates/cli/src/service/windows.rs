//! `rivulet service`: the Windows service that runs `rivulet supervise` as
//! the system at boot.
//!
//! The service runs a copy of the executable that installed it, in the
//! directory for programs, with the system's directories written out in its
//! arguments. Those hold passwords and are read by a process that may do
//! anything, so only administrators may open them. The service manager keeps
//! the supervisor alive; the supervisor keeps the kernel alive
//! ([`crate::supervise`]).
mod common;
pub(crate) use common::{request_handover, wait_for_kernel};

use crate::{
    Context, Failure,
    args::ServiceAction,
    check, paths, print,
    supervise::{STATUS_FILE, read_status},
    update_windows::{self, Installation},
    with_reason,
};
use common::{
    Definition, Loaded, SERVICE_STOP_SECONDS, now_ms, remove, report_uninstall, status_text,
};
use rivulet_control::{ErrorCode, Reason, RpcError};
use rivulet_windows::{fs, service, system};
use std::{
    fmt::Write as _,
    path::{Path, PathBuf},
    time::Duration,
};

pub(crate) const NAME: &str = "rivulet";
/// Files that belong beside the executable: the driver library for TUN and
/// its license.
const COMPANIONS: [&str; 2] = ["wintun.dll", "wintun-license.txt"];
/// The documentation `rivulet --help` points at, beside the executable too.
const DOCS: &str = "docs";
/// How long the service may take to stop: longer than the supervisor waits
/// for its kernel.
const STOP_LIMIT: Duration = Duration::from_secs(SERVICE_STOP_SECONDS);

pub(crate) fn run(ctx: &Context, action: ServiceAction) -> Result<(), Failure> {
    let (result, reason): (_, fn() -> Reason) = match action {
        ServiceAction::Install {
            config,
            device_settings,
            download,
            name,
            restart,
            allow_console_user,
        } => (
            if device_settings.is_some() || download.is_some() {
                Err(Failure::new(
                    "--device-settings and --download are available for macOS service installation",
                ))
            } else {
                install(ctx, config, name, allow_console_user, restart)
            },
            Reason::service_install_failed,
        ),
        ServiceAction::Uninstall { purge } => {
            (uninstall(ctx, purge), Reason::service_uninstall_failed)
        }
        ServiceAction::Status => (status(ctx), Reason::service_status_failed),
    };
    with_reason(result, reason)
}

fn need_administrator() -> Result<(), Failure> {
    if paths::is_root() {
        return Ok(());
    }
    Err(Failure::from_rpc(
        RpcError::new(
            ErrorCode::Forbidden,
            "installing and removing the service needs an administrator; \
             run it in a terminal opened with \"Run as administrator\"",
        )
        .with_reason(Reason::service_permission_denied()),
    ))
}

fn failed(what: impl std::fmt::Display) -> impl FnOnce(std::io::Error) -> Failure {
    move |e| Failure::new(format!("cannot {what}: {e}"))
}

fn program_dir() -> Result<PathBuf, Failure> {
    Ok(system::program_files()
        .map_err(failed("find the directory for programs"))?
        .join("Rivulet"))
}

fn install(
    ctx: &Context,
    config: Option<PathBuf>,
    name: Option<String>,
    allow_console_user: bool,
    restart: bool,
) -> Result<(), Failure> {
    need_administrator()?;
    let paths = ctx.system_paths()?;
    rivulet_engine::check_state_dir(&paths.state_dir).map_err(|e| Failure::new(e.to_string()))?;
    paths.secure()?;
    let config = config.unwrap_or_else(|| paths.config_file.clone());
    let config = std::path::absolute(&config)
        .map_err(failed(format_args!("resolve {}", config.display())))?;
    let dir = config.parent().unwrap_or(Path::new(r"C:\"));
    if let Some(unsafe_dir) = rivulet_engine::unsafe_config_dir(dir)
        .map_err(failed(format_args!("check {}", dir.display())))?
    {
        return Err(Failure::new(format!(
            "refusing {}: {}; keep the configuration in a directory only administrators can \
             change (the service's usual one is {})",
            config.display(),
            rivulet_engine::unsafe_dir_reason(&unsafe_dir),
            paths.config_dir.display(),
        )));
    }
    let device = paths.state_dir.join("device.jsonc");
    let device = std::fs::read_to_string(device).ok();
    check::validate(&config, device.as_deref())?;
    let exe = std::env::current_exe().map_err(failed("find the rivulet executable"))?;
    let programs = program_dir()?;
    let definition = Definition {
        exe: programs.join("rivulet.exe"),
        config,
        config_dir: paths.config_dir.clone(),
        state_dir: paths.state_dir.clone(),
        cache_dir: paths.cache_dir.clone(),
        runtime_dir: paths.runtime_dir.clone(),
        allow_console_user,
        log_file: Some(log_dir(&paths).join("rivulet.log")),
    };
    let manager = service::Manager::new(NAME);
    let command = std::iter::once(definition.exe.display().to_string())
        .chain(definition.args())
        .collect::<Vec<_>>();
    let command = service::command_line(command.iter().map(String::as_str));
    let desired = service::Definition {
        display_name: "Rivulet",
        description: "Rivulet proxy core",
        command: &command,
        stop_timeout: STOP_LIMIT,
        restart_after: Duration::from_secs(5),
    };
    let _lock =
        update_windows::lock_program(&paths.state_dir).map_err(failed("lock the installation"))?;
    let prior = manager.query().map_err(failed("query the service"))?;
    // Naming a profile is an offline operation. Never change the name of
    // the active profile behind a running kernel's back.
    let named = name
        .filter(|_| prior.as_ref().is_none_or(|s| s.state == "stopped"))
        .and_then(|name| definition.call_config(name));
    let result = update_windows::install_service(
        &exe,
        &programs,
        &paths,
        &manager,
        update_windows::Manual {
            desired: &desired,
            prior: prior.as_ref(),
            restart,
        },
    )
    .map_err(|e| Failure::new(format!(
        "cannot install or start the service: {e}. Check the log in PowerShell: Get-Content -Tail 50 -LiteralPath '{}'",
        log_dir(&paths).join("rivulet.log").display().to_string().replace('\'', "''")
    )))?;
    let driver = programs.join(COMPANIONS[0]).is_file();
    let (action, reason) = match &result {
        Installation::Installed => ("installed", "no previous service"),
        Installation::Started => ("started", "the service was not running"),
        Installation::HandedOver => ("handed_over", "the running kernel accepted the new program"),
        Installation::Restarted(reason) => ("restarted", reason.as_str()),
    };
    let warnings: &[&str] = if driver {
        &[]
    } else {
        &["wintun.dll is not beside this executable: TUN will not work"]
    };
    if ctx.json {
        return print(&format!(
            "{}\n",
            serde_json::json!({"installed": NAME, "executable": definition.exe, "config": definition.config, "name": named, "warnings": warnings, "action": action, "reason": reason})
        ));
    }
    let mut text = String::new();
    for warning in warnings {
        let _ = writeln!(text, "warning: {warning}");
    }
    let _ = writeln!(
        text,
        "installed the service {NAME}\nruns {} supervise --config {}",
        definition.exe.display(),
        definition.config.display()
    );
    match result {
        Installation::HandedOver => {
            let _ = writeln!(text, "handed over to the new kernel: {reason}");
        }
        Installation::Restarted(_) => {
            let _ = writeln!(text, "restarted the service: {reason}");
        }
        Installation::Installed | Installation::Started => {}
    }
    if let Some(log) = &definition.log_file {
        let _ = writeln!(
            text,
            "log: {} (rotated at {} MiB, {} old copies kept)",
            log.display(),
            crate::args::LOG_MAX_SIZE >> 20,
            crate::args::LOG_KEEP
        );
    }
    print(&text)
}

fn log_dir(paths: &paths::Paths) -> PathBuf {
    paths.config_dir.join("log")
}

fn uninstall(ctx: &Context, purge: bool) -> Result<(), Failure> {
    need_administrator()?;
    let paths = ctx.system_paths()?;
    let manager = service::Manager::new(NAME);
    let was_installed = manager
        .query()
        .map_err(failed("ask the service manager"))?
        .is_some();
    manager
        .stop(STOP_LIMIT)
        .map_err(failed("stop the service"))?;
    manager.delete().map_err(failed("remove the service"))?;
    let mut removed = Vec::new();
    if was_installed {
        removed.push(format!("the service {NAME}"));
    }
    // The supervisor restores the network when it stops; a crash may still
    // have left changes behind.
    let report = rivulet_tun::cleanup(&paths.state_dir)
        .map_err(|e| Failure::new(format!("cannot restore the network: {e}")))?;
    match rivulet_tun::remove_driver() {
        Ok(true) => removed.push("the Wintun driver".to_owned()),
        Ok(false) => {}
        // It does nothing without an adapter, so the rest goes all the same.
        Err(e) => eprintln!("warning: the Wintun driver stays: {e}"),
    }
    remove(&log_dir(&paths), &mut removed)?;
    let programs = program_dir()?;
    if programs.is_dir() {
        // This very program may be in there.
        for name in ["rivulet.exe"].iter().chain(&COMPANIONS) {
            let file = programs.join(name);
            fs::displace(&file).map_err(failed(format_args!("remove {}", file.display())))?;
        }
        crate::update_windows::retire_setups(&programs, None);
        remove(&programs.join(DOCS), &mut Vec::new())?;
        fs::remove_displaced(&programs);
        // Stays while a program that still runs is in it.
        if std::fs::remove_dir(&programs).is_err() {
            let _ = fs::delete_at_restart(&programs);
        }
        removed.push(programs.display().to_string());
    }
    remove(&paths.runtime_dir, &mut removed)?;
    if purge {
        remove(&paths.state_dir, &mut removed)?;
        remove(&paths.cache_dir, &mut removed)?;
    } else {
        remove(&paths.state_dir.join(STATUS_FILE), &mut removed)?;
    }
    report_uninstall(ctx.json, was_installed, &removed, &report)
}

fn status(ctx: &Context) -> Result<(), Failure> {
    let paths = ctx.system_paths()?;
    let state = service::Manager::new(NAME)
        .query()
        .map_err(failed("ask the service manager"))?;
    let installed = state.is_some();
    let loaded = state.map_or_else(Loaded::default, |state| Loaded {
        loaded: true,
        state: Some(state.state.to_owned()),
        pid: state.pid,
    });
    let file = program_dir()?.join("rivulet.exe");
    // Only administrators can read it.
    let supervisor = read_status(&paths.state_dir);
    if ctx.json {
        let mut report = serde_json::json!({
            "installed": installed,
            "file": file,
            "manager": loaded,
            "supervisor": supervisor,
        });
        if !installed && supervisor.is_none() {
            report["reason"] = serde_json::json!(Reason::service_not_installed());
        }
        return print(&format!("{report}\n"));
    }
    print(&status_text(
        &file,
        installed,
        &loaded,
        supervisor.as_ref(),
        now_ms(),
    ))?;
    if installed || supervisor.is_some() {
        Ok(())
    } else {
        Err(Failure::silent())
    }
}
