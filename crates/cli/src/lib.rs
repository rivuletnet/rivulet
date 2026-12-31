//! The `rivulet` command.
//!
//! `rivulet run` loads the configuration, starts the engine and the control
//! socket and handles signals; `rivulet supervise` runs it as a child and
//! restarts it, and `rivulet service` installs that as a system service;
//! every other subcommand except `paths`, `version`, `passwd`, `cleanup` and
//! `config check|schema|import|convert` is a client of the control interface. The whole command lives in
//! this library so that [`main`] can be linked into more than one executable.
#![deny(missing_docs)]
#![deny(unsafe_code)]

#[cfg(target_os = "macos")]
mod apps;
mod args;
mod block;
mod check;
mod cleanup;
mod client;
#[cfg(unix)]
mod codesign;
mod complete;
mod convert;
mod daemon;
mod import;
#[cfg(unix)]
mod inherit;
mod lifeline;
mod logfile;
mod output;
mod panel;
mod passwd;
mod paths;
mod relaunch;
mod remote;
#[cfg_attr(windows, path = "service/windows.rs")]
mod service;
mod share;
mod signals;
mod supervise;
mod taildrop;
#[path = "text.gen.rs"]
mod text;
#[cfg(target_os = "linux")]
mod update_linux;
#[cfg(windows)]
mod update_windows;
mod upgrade;

use args::{Cli, Command, ConfigAction, ConfigArgs};
use paths::{Overrides, Paths, Platform, ProcessEnv};
use rivulet_control::{ErrorCode, Reason, ReasonCode, RpcError};
use rivulet_engine::Registry;
use std::{
    io::{self, Write},
    path::PathBuf,
    process::ExitCode,
};

// Large blocks get their own pages. See LargeAllocator for the platform thresholds.
#[cfg(any(
    target_os = "macos",
    all(target_os = "linux", target_env = "gnu"),
    windows
))]
#[global_allocator]
static ALLOCATOR: rivulet_engine::LargeAllocator = rivulet_engine::LargeAllocator;

/// Identifies this build: the version, the commit and `.dirty` for
/// uncommitted changes (or the build's `RIVULET_BUILD`). `daemon.info`
/// reports it, and Tailscale endpoints use it as their client version.
pub const BUILD: &str = env!("RIVULET_BUILD");

/// Protocol registry of this build: SOCKS5, HTTP and mixed inbounds, the
/// SOCKS5, HTTP, Naive, Snell, Shadowsocks, AnyTLS, VLESS, Trojan, VMess, TUIC, Hysteria2 and Tsubasa outbounds, the
/// Tailscale endpoint, plus the engine's built-in direct, block and group
/// outbounds.
pub fn registry() -> Registry {
    let mut registry = Registry::new();
    registry
        .register_inbound(rivulet_proto_socks::SocksFactory)
        .and_then(|r| r.register_inbound(rivulet_proto_http::HttpFactory))
        .and_then(|r| r.register_inbound(rivulet_proto_mixed::MixedFactory))
        .and_then(|r| r.register_outbound(rivulet_proto_socks::SocksOutboundFactory))
        .and_then(|r| r.register_outbound(rivulet_proto_http::HttpOutboundFactory))
        .and_then(|r| r.register_outbound(rivulet_proto_naive::NaiveFactory::new()))
        .and_then(|r| r.register_outbound(rivulet_proto_trojan::TrojanFactory))
        .and_then(|r| r.register_outbound(rivulet_proto_vmess::VmessFactory))
        .and_then(|r| r.register_outbound(rivulet_proto_tuic::TuicFactory))
        .and_then(|r| r.register_outbound(rivulet_proto_masque::MasqueFactory))
        .and_then(|r| r.register_outbound(rivulet_proto_trusttunnel::TrustTunnelFactory))
        .and_then(|r| r.register_outbound(rivulet_proto_vless::VlessFactory))
        .and_then(|r| r.register_outbound(rivulet_proto_tsubasa::TsubasaFactory))
        .and_then(|r| r.register_outbound(rivulet_proto_hysteria2::Hysteria2Factory))
        .and_then(|r| r.register_outbound(rivulet_proto_snell::SnellFactory))
        .and_then(|r| r.register_outbound(rivulet_proto_shadowsocks::ShadowsocksFactory))
        .and_then(|r| r.register_outbound(rivulet_proto_anytls::AnyTlsFactory::new()))
        .and_then(|r| r.register_endpoint(rivulet_proto_tailscale::TailscaleFactory::new(BUILD)))
        .and_then(|r| r.register_endpoint(rivulet_proto_wireguard::WireGuardFactory))
        .expect("protocol type names are distinct");
    registry
}

pub use args::GROUPS as COMMAND_GROUPS;

/// The command-line syntax of `rivulet`, with the help layout every page
/// shares; the tests check its structure.
pub fn command() -> clap::Command {
    args::command()
}

/// Parses the process arguments and runs the command.
pub fn main() -> ExitCode {
    #[cfg(windows)]
    if std::env::args_os().skip(1).eq([update_windows::WORKER]) {
        return match update_windows::worker() {
            Ok(()) => ExitCode::SUCCESS,
            Err(_) => ExitCode::FAILURE,
        };
    }
    // A shell asking what may come next ends here.
    clap_complete::CompleteEnv::with_factory(complete::command).complete();
    // launchd and some shells start processes with a soft limit of 256 open
    // files, which a busy TUN uses up (see `rivulet_engine::raise_open_file_limit`).
    rivulet_engine::raise_open_file_limit();
    let cli = match args::parse() {
        Ok(cli) => cli,
        Err(e)
            if e.use_stderr()
                && std::env::args_os()
                    .skip(1)
                    .take_while(|a| a != "--")
                    .any(|a| a == "--json") =>
        {
            let failure = Failure::from_rpc(RpcError::new(ErrorCode::InvalidParams, e.to_string()));
            let _ = writeln!(io::stderr(), "{}", failure.report(true, false).unwrap());
            return ExitCode::from(2);
        }
        Err(e) => e.exit(),
    };
    #[cfg(target_os = "macos")]
    if let Command::Run(args) = &cli.command
        && args.takeover.is_some()
    {
        upgrade::prepare_allocator();
    }
    let (json, show_secrets) = (cli.json, cli.show_secrets);
    match dispatch(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(failure) => {
            if let Some(report) = failure.report(json, show_secrets) {
                let _ = writeln!(io::stderr(), "{report}");
            }
            ExitCode::from(failure.code)
        }
    }
}

/// A command failed. The error, if any, goes to standard error: in words, or
/// with `--json` as `{"error": …}` with the fields of the control interface.
#[derive(Debug)]
pub(crate) struct Failure {
    error: Option<Box<RpcError>>,
    /// What to say instead of the error's own message.
    words: Option<String>,
    code: u8,
}
impl Failure {
    /// Failure with an explanation and exit status 1.
    pub fn new(message: impl Into<String>) -> Self {
        Self::from_rpc(RpcError {
            code: -32000, // Local execution failure, outside the kernel's RPC errors.
            message: message.into(),
            data: None,
            reason_code: None,
            params: None,
        })
    }
    pub fn with_data(mut self, data: serde_json::Value) -> Self {
        if let Some(error) = &mut self.error {
            error.data = Some(data);
        }
        self
    }
    pub fn from_rpc(error: RpcError) -> Self {
        Self {
            error: Some(Box::new(error)),
            words: None,
            code: 1,
        }
    }
    /// An error of the kernel, with what this command makes of it.
    pub fn explained(error: RpcError, words: String) -> Self {
        Self {
            words: Some(words),
            ..Self::from_rpc(error)
        }
    }
    /// Says `words` instead, for an error of the kernel with `code`.
    pub fn when(mut self, code: ErrorCode, words: String) -> Self {
        if self.error.as_ref().is_some_and(|e| e.code == code as i32) {
            self.words = Some(words);
        }
        self
    }
    fn system_denied(&self) -> bool {
        self.error
            .as_ref()
            .is_some_and(|e| e.reason_code == Some(ReasonCode::ServicePermissionDenied))
    }
    pub fn message(&self) -> Option<&str> {
        let error = self.error.as_deref()?;
        Some(self.words.as_ref().unwrap_or(&error.message))
    }
    /// What goes to standard error.
    fn report(&self, json: bool, show_secrets: bool) -> Option<String> {
        if json {
            let mut value = serde_json::json!({"error": self.error.as_ref()?});
            if !show_secrets {
                rivulet_config::secrets::hide(&mut value);
            }
            return Some(value.to_string());
        }
        // What can be done about it, on a line of its own.
        let error = self.error.as_deref()?;
        let reason = error.reason_code.clone().map(|code| Reason {
            code,
            params: error.params.clone().unwrap_or_default(),
        });
        let next = reason
            .filter(|_| self.words.is_none())
            .and_then(|reason| Some((output::reason(&reason), output::next_step(&reason)?)))
            .map(|(phrase, next)| format!("{phrase}\n{next}"));
        let message = next.as_deref().or(self.message())?;
        Some(if show_secrets {
            format!("rivulet: {message}")
        } else {
            format!("rivulet: {}", rivulet_config::secrets::hide_text(message))
        })
    }
    /// Failure already reported on standard output or error.
    pub fn silent() -> Self {
        Self {
            error: None,
            words: None,
            code: 1,
        }
    }
}

/// Gives a failure without a reason of its own the one of the command.
fn with_reason(
    result: Result<(), Failure>,
    default_reason: impl FnOnce() -> Reason,
) -> Result<(), Failure> {
    result.map_err(|mut failure| {
        if let Some(error) = &mut failure.error
            && matches!(error.reason_code, None | Some(ReasonCode::RpcInternal))
        {
            **error = error.as_ref().clone().with_reason(default_reason());
        }
        failure
    })
}

/// Writes to standard output. A closed pipe ends the command quietly.
pub(crate) fn print(text: &str) -> Result<(), Failure> {
    let mut out = io::stdout().lock();
    match out.write_all(text.as_bytes()).and_then(|()| out.flush()) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => Err(Failure::silent()),
        Err(e) => Err(Failure::new(format!("cannot write output: {e}"))),
    }
}

/// Global options a subcommand may need.
pub(crate) struct Context {
    overrides: Overrides,
    socket: Option<PathBuf>,
    json: bool,
    show_secrets: bool,
    /// The paired device the command is about, instead of this one.
    device: Option<String>,
    /// The agent running the command.
    agent: Option<String>,
    /// The command's words, such as `rivulet groups select`.
    words: String,
}
impl Context {
    /// Who makes the changes this command asks for, unless `--actor` says:
    /// the agent running it, or else the command.
    fn actor(&self) -> String {
        self.agent.clone().unwrap_or_else(|| self.words.clone())
    }
    fn paths(&self) -> Result<Paths, Failure> {
        Paths::resolve(
            &self.overrides,
            &ProcessEnv,
            paths::is_root(),
            Platform::current(),
        )
        .map_err(Failure::new)
    }
    /// The system service's directories (root's), with the same overrides.
    fn system_paths(&self) -> Result<Paths, Failure> {
        Paths::resolve(&self.overrides, &ProcessEnv, true, Platform::current())
            .map_err(Failure::new)
    }
    /// The configuration file named on the command line, or the default one.
    fn config_file(&self, given: Option<PathBuf>) -> Result<PathBuf, Failure> {
        match given {
            Some(path) => Ok(path),
            None => Ok(self.paths()?.config_file),
        }
    }
}

/// The agent running this command, as it names itself in the environment. A
/// name for the record and nothing more: anyone can set these.
fn agent(env: &dyn paths::Env) -> Option<String> {
    let set = |name: &str| {
        env.var(name)
            .and_then(|v| v.into_string().ok())
            .filter(|v| !v.trim().is_empty())
    };
    // `claude-code_2-1-357_agent` stays one agent when its version changes.
    let name = |v: String| {
        let version = v
            .match_indices('_')
            .find(|(at, _)| v[at + 1..].starts_with(|c: char| c.is_ascii_digit()));
        match version {
            Some((at, _)) if at > 0 => v[..at].to_owned(),
            _ => v,
        }
    };
    set("AI_AGENT").map(name).or_else(|| {
        [
            // https://code.claude.com/docs/en/env-vars
            ("CLAUDECODE", "claude-code"),
            // openai/codex, codex-rs/core/src/exec_env.rs
            ("CODEX_THREAD_ID", "codex"),
            // google-gemini/gemini-cli, docs/tools/shell.md
            ("GEMINI_CLI", "gemini-cli"),
        ]
        .into_iter()
        .find_map(|(name, agent)| set(name).map(|_| agent.to_owned()))
    })
}

/// Whether a command does its work without asking a kernel, or about this
/// device's kernel itself.
fn works_here(command: &Command) -> bool {
    match command {
        Command::Run(_)
        | Command::Supervise(_)
        | Command::Service(_)
        | Command::Update(_)
        | Command::Upgrade(_)
        | Command::Version
        | Command::Licenses
        | Command::Paths
        | Command::Passwd
        | Command::Share(_)
        | Command::Cleanup => true,
        #[cfg(windows)]
        Command::UserProxy => true,
        Command::Config(ConfigArgs { action }) => matches!(
            action,
            ConfigAction::Convert { .. }
                | ConfigAction::Import(_)
                | ConfigAction::Check(_)
                | ConfigAction::Schema
        ),
        _ => false,
    }
}

fn dispatch(cli: Cli) -> Result<(), Failure> {
    let ctx = Context {
        overrides: Overrides {
            config_dir: cli.dirs.config_dir,
            state_dir: cli.dirs.state_dir,
            cache_dir: cli.dirs.cache_dir,
            runtime_dir: cli.dirs.runtime_dir,
        },
        socket: cli.socket,
        json: cli.json,
        show_secrets: cli.show_secrets,
        device: cli.on_device,
        agent: agent(&ProcessEnv),
        words: cli.words,
    };
    if ctx.device.is_some() && works_here(&cli.command) {
        return Err(Failure::new(format!(
            "{} works on this device only, not with --device",
            ctx.words
        )));
    }
    match cli.command {
        Command::Run(args) => {
            let paths = ctx.paths()?;
            let config = ctx.config_file(args.config.config.clone())?;
            let config = std::path::absolute(&config)
                .map_err(|e| Failure::new(format!("cannot resolve {}: {e}", config.display())))?;
            daemon::run(paths, config, &args)
        }
        Command::Supervise(args) => {
            let paths = ctx.paths()?;
            let config = ctx.config_file(args.run.config.config.clone())?;
            let config = std::path::absolute(&config)
                .map_err(|e| Failure::new(format!("cannot resolve {}: {e}", config.display())))?;
            supervise::run(paths, config, &args)
        }
        #[cfg(windows)]
        Command::UserProxy => {
            rivulet_tun::serve_proxy_helper(io::stdin().lock(), io::stdout().lock())
                .map_err(|e| print(&e.to_string()).map_or_else(|f| f, |()| Failure::silent()))
        }
        Command::Service(args) => service::run(&ctx, args.action),
        Command::Upgrade(args) => with_reason(client::run(&ctx, Command::Upgrade(args)), || {
            Reason::service_upgrade_failed("request".into())
        }),
        Command::Licenses => {
            let text = [
                include_str!(concat!(env!("OUT_DIR"), "/licenses.txt")),
                panel::licenses(),
            ]
            .concat();
            if ctx.json {
                print(&format!("{}\n", serde_json::to_string(&text).unwrap()))
            } else {
                print(&text)
            }
        }
        Command::Version => {
            let info = rivulet_control::types::BuildInfo {
                version: env!("CARGO_PKG_VERSION").into(),
                build: BUILD.into(),
                handover_version: rivulet_engine::upgrade::VERSION,
            };
            if ctx.json {
                print(&format!("{}\n", serde_json::to_string(&info).unwrap()))
            } else {
                print(&format!(
                    "rivulet {} (handover version {})\n",
                    info.build, info.handover_version
                ))
            }
        }
        Command::Paths => {
            // Directories given here are the ones asked about.
            let running = if ctx.overrides.names_files() {
                None
            } else {
                Some(client::running(&ctx))
            };
            let denied = matches!(&running, Some(Err(e)) if e.system_denied());
            let (paths, kernel, why) = match running {
                Some(Ok(running)) => {
                    let kernel = serde_json::json!({"pid": running.pid, "build": running.build});
                    (running.paths, Some(kernel), None)
                }
                Some(Err(why)) => (
                    if denied {
                        ctx.system_paths()?
                    } else {
                        ctx.paths()?
                    },
                    None,
                    why.message().map(str::to_owned),
                ),
                None => (ctx.paths()?, None, None),
            };
            if ctx.json {
                let mut value = serde_json::to_value(&paths).unwrap();
                value["kernel"] = kernel.into();
                if denied {
                    value["access_denied"] = true.into();
                }
                print(&format!(
                    "{}\n",
                    serde_json::to_string_pretty(&value).unwrap()
                ))
            } else {
                let kernel = match &kernel {
                    Some(kernel) => Some(format!("running, pid {}", kernel["pid"])),
                    None => why,
                };
                print(&output::paths(&paths, kernel.as_deref()))
            }
        }
        Command::Config(ConfigArgs {
            action: ConfigAction::Convert { file, output },
        }) => convert::run(&file, output.as_deref(), ctx.json),
        Command::Config(ConfigArgs {
            action: ConfigAction::Import(args),
        }) => import::run(&args, ctx.json),
        Command::Config(ConfigArgs {
            action: ConfigAction::Check(args),
        }) => {
            // Without a file or directories, the running kernel's.
            let running = if args.file.is_none() && !ctx.overrides.names_files() {
                match client::running(&ctx) {
                    Err(e) if e.system_denied() => return Err(e),
                    result => result.ok(),
                }
            } else {
                None
            };
            match running {
                Some(running) => check::run_running(&running.paths, ctx.json),
                None => check::run(
                    &ctx.config_file(args.file)?,
                    &ctx.paths()?.state_dir,
                    ctx.json,
                ),
            }
        }
        Command::Config(ConfigArgs {
            action: ConfigAction::Schema,
        }) => print(&rivulet_config::schema::schema_text()),
        Command::Passwd => passwd::run(ctx.json),
        Command::Share(args) => share::run(args.action, ctx.json),
        Command::Cleanup => cleanup::run(&ctx.paths()?, ctx.json),
        command => client::run(&ctx, command),
    }
}

#[cfg(test)]
mod tests {
    use super::{agent, paths, registry};

    #[test]
    fn agents_are_known_by_what_they_set() {
        struct Env(&'static [(&'static str, &'static str)]);
        impl paths::Env for Env {
            fn var(&self, name: &str) -> Option<std::ffi::OsString> {
                let found = self.0.iter().find(|(n, _)| *n == name);
                found.map(|(_, value)| value.into())
            }
        }
        let name = |vars| agent(&Env(vars));
        assert_eq!(name(&[]), None);
        assert_eq!(name(&[("AI_AGENT", " ")]), None);
        assert_eq!(
            name(&[
                ("CLAUDECODE", "1"),
                ("AI_AGENT", "claude-code_2-1-357_agent")
            ])
            .as_deref(),
            Some("claude-code")
        );
        assert_eq!(
            name(&[("AI_AGENT", "my_agent")]).as_deref(),
            Some("my_agent")
        );
        assert_eq!(name(&[("CLAUDECODE", "1")]).as_deref(), Some("claude-code"));
        assert_eq!(name(&[("CODEX_THREAD_ID", "t")]).as_deref(), Some("codex"));
        assert_eq!(name(&[("GEMINI_CLI", "1")]).as_deref(), Some("gemini-cli"));
    }

    #[test]
    fn naive_outbound_is_registered() {
        let text = r#"{
            "nodes": [{
                "type": "naive", "name": "proxy",
                "server": "proxy.example.com:443",
                "username": "REPLACE_ME", "password": "REPLACE_ME"
            }],
            "final": "proxy"
        }"#;
        rivulet_config::parse_config(text, &registry()).expect("naive outbound accepted");
    }

    #[test]
    fn snell_outbound_is_registered() {
        let text = r#"{
            "nodes": [{
                "type": "snell", "name": "proxy",
                "server": "proxy.example.com:8443",
                "psk": "REPLACE_ME_PSK", "version": 6, "mode": "default"
            }],
            "final": "proxy"
        }"#;
        rivulet_config::parse_config(text, &registry()).expect("snell outbound accepted");
    }

    #[test]
    fn anytls_outbound_is_registered() {
        let text = r#"{
            "nodes": [{
                "type": "anytls", "name": "proxy",
                "server": "proxy.example.com:443", "password": "secret",
                "tls": {"enabled": true, "server_name": "proxy.example.com"}
            }],
            "final": "proxy"
        }"#;
        rivulet_config::parse_config(text, &registry()).expect("anytls outbound accepted");
    }

    #[test]
    fn shadowsocks_outbound_is_registered() {
        let text = r#"{
            "nodes": [{
                "type": "shadowsocks", "name": "proxy",
                "server": "proxy.example.com:8388",
                "method": "2022-blake3-aes-128-gcm", "password": "AAAAAAAAAAAAAAAAAAAAAA=="
            }],
            "final": "proxy"
        }"#;
        rivulet_config::parse_config(text, &registry()).expect("shadowsocks outbound accepted");
    }
}
