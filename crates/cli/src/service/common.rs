//! What the service is on every system: its command, how its state is told,
//! and removing files.
use crate::{Failure, output, print, supervise::Status};
use serde::Serialize;
use std::{
    fmt::Write as _,
    path::{Path, PathBuf},
};

/// The manager's outer kill limit also covers restoring settings, saving
/// state and stopping an older kernel during replacement. Independent of
/// the grace period for client connections.
pub(super) const SERVICE_STOP_SECONDS: u64 = 20;

/// The old kernel gives its replacement 60 seconds to start. Allow time
/// for the reply, but do not wait forever on a stalled control socket.
pub(crate) fn request_handover(
    socket: &Path,
    executable: &Path,
) -> Result<rivulet_control::types::UpgradeResult, rivulet_control::ClientError> {
    use rivulet_control::{Client, methods::DaemonUpgrade, types::UpgradeRequest};
    use std::{io, time::Duration};
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            tokio::time::timeout(Duration::from_secs(65), async {
                let mut client = Client::connect(socket).await?;
                client
                    .call::<DaemonUpgrade>(&UpgradeRequest {
                        binary: Some(executable.display().to_string()),
                        ..Default::default()
                    })
                    .await
            })
            .await
            .map_err(|_| {
                io::Error::new(
                    io::ErrorKind::TimedOut,
                    "service handover did not reply within 65 s",
                )
            })?
        })
}

/// The kernel binds its control socket before starting its listeners.
/// Only a reply from the expected process establishes readiness.
pub(crate) fn wait_for_kernel(
    version: &str,
    pipe: &Path,
    accepts: impl Fn(u32) -> bool,
) -> std::io::Result<()> {
    wait_until(version, pipe, accepts, std::time::Duration::from_secs(30))
}

fn wait_until(
    version: &str,
    pipe: &Path,
    accepts: impl Fn(u32) -> bool,
    limit: std::time::Duration,
) -> std::io::Result<()> {
    use rivulet_control::{Client, methods::DaemonInfoMethod, types::Empty};
    use std::time::Duration;
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            tokio::time::timeout(limit, async {
                loop {
                    if let Ok(mut client) = Client::connect(pipe).await
                        && let Ok(info) = client.call::<DaemonInfoMethod>(&Empty {}).await
                        && info.version == version
                        && accepts(info.pid)
                    {
                        return;
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            })
            .await
            .map_err(|_| {
                std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    format!(
                        "new kernel did not answer on {} within {} s",
                        pipe.display(),
                        limit.as_secs()
                    ),
                )
            })
        })
}

#[cfg(unix)]
#[test]
fn a_bound_socket_without_a_reply_is_not_ready() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("control");
    let _listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    let error = wait_until(
        "test",
        &socket,
        |_| true,
        std::time::Duration::from_millis(50),
    )
    .unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
}

/// What the service runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Definition {
    /// The `rivulet` executable.
    pub exe: PathBuf,
    /// The configuration file.
    pub config: PathBuf,
    pub config_dir: PathBuf,
    pub state_dir: PathBuf,
    pub cache_dir: PathBuf,
    pub runtime_dir: PathBuf,
    /// Let the user at the console use the control socket (`--allow-console-user`).
    pub allow_console_user: bool,
    /// The supervisor's rotated log file (`--log-file`); none under systemd,
    /// whose journal keeps the log.
    pub log_file: Option<PathBuf>,
}
impl Definition {
    /// The arguments after the executable.
    pub fn args(&self) -> Vec<String> {
        let mut args = Vec::new();
        for (flag, dir) in [
            ("--config-dir", &self.config_dir),
            ("--state-dir", &self.state_dir),
            ("--cache-dir", &self.cache_dir),
            ("--runtime-dir", &self.runtime_dir),
        ] {
            args.push(flag.to_string());
            args.push(dir.display().to_string());
        }
        args.extend([
            "supervise".into(),
            "--config".into(),
            self.config.display().to_string(),
        ]);
        if self.allow_console_user {
            args.push("--allow-console-user".into());
        }
        if let Some(file) = &self.log_file {
            args.push("--log-file".into());
            args.push(file.display().to_string());
        }
        args
    }

    /// Calls the configuration `name`, unless that cannot be its name.
    /// Returns the name then. The service must not run.
    pub fn call_config(&self, name: String) -> Option<String> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .ok()?;
        let called = runtime.block_on(rivulet_engine::name_startup(
            &self.config,
            &self.state_dir,
            &self.cache_dir,
            &crate::registry(),
            &name,
        ));
        called.ok().map(|()| name)
    }
}

/// The service manager's view of the service.
#[derive(Debug, Default, Serialize)]
pub(super) struct Loaded {
    /// The manager knows the service.
    pub loaded: bool,
    /// Its state in the manager's words, such as `running`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    /// The supervisor's process ID.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
}

/// Removes `path` (a file or a whole directory) if it exists; says whether
/// it did.
pub(super) fn remove(path: &Path, removed: &mut Vec<String>) -> Result<(), Failure> {
    let result = match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => std::fs::remove_dir_all(path),
        Ok(_) => std::fs::remove_file(path),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => Err(e),
    };
    result.map_err(|e| Failure::new(format!("cannot remove {}: {e}", path.display())))?;
    removed.push(path.display().to_string());
    Ok(())
}

pub(super) fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

pub(super) fn status_text(
    file: &Path,
    installed: bool,
    loaded: &Loaded,
    supervisor: Option<&Status>,
    now: u64,
) -> String {
    let mut text = String::new();
    if installed {
        let _ = writeln!(text, "service: installed ({})", file.display());
    } else {
        let _ = writeln!(text, "service: not installed");
    }
    match (loaded.loaded, &loaded.state, loaded.pid) {
        (false, _, _) => {
            let _ = writeln!(text, "manager: not loaded");
        }
        (true, state, pid) => {
            let _ = writeln!(
                text,
                "manager: {}{}",
                state.as_deref().unwrap_or("loaded"),
                pid.map(|p| format!(", supervisor pid {p}"))
                    .unwrap_or_default()
            );
        }
    }
    let Some(s) = supervisor else {
        return text;
    };
    let _ = writeln!(
        text,
        "supervisor: {} since {}{}, {} restart{}",
        s.state,
        output::ago(s.since_ms, now),
        s.kernel_pid
            .map(|p| format!(", kernel pid {p}"))
            .unwrap_or_default(),
        s.restarts,
        if s.restarts == 1 { "" } else { "s" }
    );
    if let Some(reason) = &s.reason {
        let _ = writeln!(text, "stopped: {reason}");
    }
    if let Some(failure) = &s.last_failure {
        let _ = writeln!(
            text,
            "last failure {}: {}",
            output::ago(failure.at_ms, now),
            failure.reason
        );
    }
    text
}

/// Says what uninstalling removed and reverted.
pub(super) fn report_uninstall(
    json: bool,
    was_installed: bool,
    removed: &[String],
    report: &rivulet_tun::CleanupReport,
) -> Result<(), Failure> {
    if json {
        return print(&format!(
            "{}\n",
            serde_json::json!({
                "was_installed": was_installed,
                "removed": removed,
                "reverted": report.reverted,
                "failed": report.failed.iter().map(|f| serde_json::json!({"change": f.change, "error": f.error.to_string()})).collect::<Vec<_>>(),
            })
        ));
    }
    let mut text = String::new();
    if !was_installed {
        text.push_str("the service was not installed\n");
    }
    for path in removed {
        let _ = writeln!(text, "removed {path}");
    }
    for change in &report.reverted {
        let _ = writeln!(text, "reverted: {change}");
    }
    for failed in &report.failed {
        let _ = writeln!(text, "failed: {}: {}", failed.change, failed.error);
    }
    print(&text)?;
    if report.failed.is_empty() {
        Ok(())
    } else {
        let program = if cfg!(unix) {
            "sudo rivulet"
        } else {
            "rivulet"
        };
        Err(Failure::new(format!(
            "some network changes could not be reverted; `{program} cleanup` tries again"
        )))
    }
}
