//! Starting another kernel with this one's settings.
use crate::{args::LogLevel, paths::Paths};
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
};

/// Apply the same environment on startup, restart and both upgrade paths.
/// Existing launchd jobs may predate the allocator setting.
pub(crate) fn kernel_command(exe: &Path) -> tokio::process::Command {
    let mut command = tokio::process::Command::new(exe);
    command.env_remove("RIVULET_LOG_LEVEL");
    #[cfg(target_os = "macos")]
    if std::env::var_os("MallocSpaceEfficient").is_none() {
        command.env("MallocSpaceEfficient", "1");
    }
    command
}

/// How to start a kernel like this one.
#[derive(Clone, Debug)]
pub(crate) struct Relaunch {
    pub paths: Paths,
    pub config: PathBuf,
    pub log_level: LogLevel,
    pub shutdown_timeout: u64,
    pub allow_console_user: bool,
    pub ios_shape: bool,
}

impl Relaunch {
    /// The arguments of `rivulet run`, with the directories written out.
    pub fn run_args(&self, supervisor: Option<u32>, takeover: Option<&Path>) -> Vec<OsString> {
        let level = format!("{:?}", self.log_level).to_lowercase();
        let mut args: Vec<OsString> = vec![
            "--state-dir".into(),
            self.paths.state_dir.clone().into(),
            "--cache-dir".into(),
            self.paths.cache_dir.clone().into(),
            "--runtime-dir".into(),
            self.paths.runtime_dir.clone().into(),
            "--config-dir".into(),
            self.paths.config_dir.clone().into(),
            "run".into(),
            "--config".into(),
            self.config.clone().into(),
            "--log-level".into(),
            level.into(),
            "--shutdown-timeout".into(),
            self.shutdown_timeout.to_string().into(),
        ];
        if let Some(pid) = supervisor {
            args.push("--supervisor-pid".into());
            args.push(pid.to_string().into());
        }
        if self.ios_shape {
            args.extend(["--shape".into(), "ios".into()]);
        }
        if self.allow_console_user {
            args.push("--allow-console-user".into());
        }
        if let Some(path) = takeover {
            args.push("--takeover".into());
            args.push(path.into());
        }
        args
    }
}
