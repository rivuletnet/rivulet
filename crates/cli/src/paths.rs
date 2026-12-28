//! Configuration, state, cache and runtime directories.
use serde::Serialize;
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
};

/// Name of the configuration file inside the configuration directory.
pub const CONFIG_FILE: &str = "config.jsonc";
/// Name of the control socket inside the runtime directory.
pub const SOCKET_FILE: &str = "control.sock";
/// Directory name appended to every per-user base directory.
const APP: &str = "rivulet";

/// Whose directories apply: the invoking user's, or the system service's (root).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    /// XDG base directories of the invoking user; on Windows those under
    /// `AppData`.
    User,
    /// System directories used when running as root, or elevated on Windows.
    System,
}

/// Operating-system family that decides the system directories.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Platform {
    /// macOS: system directories live under `/usr/local` and `/var/run`.
    MacOs,
    /// Linux and every other Unix.
    Linux,
    /// Windows: system directories live under `ProgramData`.
    Windows,
}
impl Platform {
    /// The platform this binary was built for.
    pub const fn current() -> Self {
        if cfg!(target_os = "macos") {
            Self::MacOs
        } else if cfg!(windows) {
            Self::Windows
        } else {
            Self::Linux
        }
    }
}

/// Explicit directory choices from command-line flags or `RIVULET_*` variables.
#[derive(Clone, Debug, Default)]
pub struct Overrides {
    /// Replaces the configuration directory.
    pub config_dir: Option<PathBuf>,
    /// Replaces the state directory.
    pub state_dir: Option<PathBuf>,
    /// Replaces the cache directory.
    pub cache_dir: Option<PathBuf>,
    /// Replaces the runtime directory.
    pub runtime_dir: Option<PathBuf>,
}

impl Overrides {
    /// Whether the caller says where the files are, rather than the kernel.
    pub fn names_files(&self) -> bool {
        self.config_dir.is_some() || self.state_dir.is_some() || self.cache_dir.is_some()
    }
}

/// The four directories in effect, plus the files derived from them.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Paths {
    /// Whether these are user or system directories.
    pub scope: Scope,
    /// Holds `config.jsonc`.
    pub config_dir: PathBuf,
    /// Default configuration file.
    pub config_file: PathBuf,
    /// Runtime state and configuration history.
    pub state_dir: PathBuf,
    /// Re-downloadable data.
    pub cache_dir: PathBuf,
    /// Holds the control socket.
    pub runtime_dir: PathBuf,
    /// Control socket the daemon binds.
    pub socket: PathBuf,
}

/// Process environment consulted when resolving defaults.
pub trait Env {
    /// Value of variable `name`, if set.
    fn var(&self, name: &str) -> Option<OsString>;
}
/// The real process environment.
#[derive(Clone, Copy, Debug)]
pub struct ProcessEnv;
impl Env for ProcessEnv {
    fn var(&self, name: &str) -> Option<OsString> {
        // What the environment says there, a user could have changed.
        #[cfg(windows)]
        if name == "ProgramData" {
            return rivulet_windows::system::program_data().ok().map(Into::into);
        }
        std::env::var_os(name)
    }
}

/// An XDG variable counts only when it is set to an absolute path; the
/// specification says relative values are invalid and must be ignored.
fn xdg(env: &dyn Env, name: &str) -> Option<PathBuf> {
    env.var(name).map(PathBuf::from).filter(|p| p.is_absolute())
}

fn home(env: &dyn Env) -> Result<PathBuf, String> {
    xdg(env, "HOME").ok_or_else(|| {
        "HOME is not set to an absolute path; pass the directories explicitly".to_string()
    })
}

/// Per-user base under `$XDG_<name>`, falling back to `$HOME/<fallback>`.
fn user_base(env: &dyn Env, name: &str, fallback: &str) -> Result<PathBuf, String> {
    match xdg(env, name) {
        Some(base) => Ok(base.join(APP)),
        None => Ok(home(env)?.join(fallback).join(APP)),
    }
}

/// `$XDG_RUNTIME_DIR/rivulet`. Where the variable is missing, `$TMPDIR/rivulet`
/// on macOS, which gives each user a private one, and otherwise a directory of
/// the user's own name in `/tmp`, which everyone shares.
fn user_runtime(platform: Platform, env: &dyn Env) -> Result<PathBuf, String> {
    if platform == Platform::Windows {
        return windows_base(env, "LOCALAPPDATA", "run");
    }
    let private = xdg(env, "XDG_RUNTIME_DIR").or_else(|| match platform {
        Platform::MacOs => xdg(env, "TMPDIR"),
        _ => None,
    });
    Ok(match private {
        Some(dir) => dir.join(APP),
        None => PathBuf::from(format!("/tmp/{APP}-{}", rivulet_control::current_user())),
    })
}

/// `%<name>%\Rivulet`, or a directory in it.
fn windows_base(env: &dyn Env, name: &str, sub: &str) -> Result<PathBuf, String> {
    let base = xdg(env, name).ok_or_else(|| {
        format!("{name} is not set to an absolute path; pass the directories explicitly")
    })?;
    let base = base.join("Rivulet");
    Ok(if sub.is_empty() { base } else { base.join(sub) })
}

/// System directory for one purpose.
fn system(
    platform: Platform,
    env: &dyn Env,
    linux: &str,
    macos: &str,
    windows: &str,
) -> Result<PathBuf, String> {
    match platform {
        Platform::Linux => Ok(PathBuf::from(linux)),
        Platform::MacOs => Ok(PathBuf::from(macos)),
        Platform::Windows => windows_base(env, "ProgramData", windows),
    }
}

fn system_runtime(platform: Platform, env: &dyn Env) -> Result<PathBuf, String> {
    system(platform, env, "/run/rivulet", "/var/run/rivulet", "run")
}

/// The control socket belonging to a runtime directory. On Windows it is a
/// named pipe, which is in no directory: `rivulet` for the system's,
/// `rivulet-<security identifier>` for a user's, and otherwise a name made
/// from the directory's.
fn socket(platform: Platform, env: &dyn Env, runtime_dir: &Path) -> PathBuf {
    if platform != Platform::Windows {
        return runtime_dir.join(SOCKET_FILE);
    }
    let is = |dir: Result<PathBuf, String>| dir.is_ok_and(|dir| dir == runtime_dir);
    let suffix = if is(system_runtime(platform, env)) {
        String::new()
    } else if is(user_runtime(platform, env)) {
        format!("-{}", rivulet_control::current_user())
    } else {
        let name = runtime_dir.to_string_lossy().to_lowercase();
        let hash = rivulet_tls::crypto::sha256(&[name.as_bytes()]);
        let hash: String = hash[..8].iter().map(|b| format!("{b:02x}")).collect();
        format!("-{hash}")
    };
    PathBuf::from(format!("{}{suffix}", rivulet_control::SYSTEM_PIPE))
}

impl Paths {
    /// Resolves every directory: overrides first, then the system directories
    /// for root or the XDG directories for other users.
    ///
    /// A directory that is overridden never consults the environment, so
    /// fully overridden paths resolve even without `HOME`.
    pub fn resolve(
        overrides: &Overrides,
        env: &dyn Env,
        root: bool,
        platform: Platform,
    ) -> Result<Self, String> {
        let scope = if root { Scope::System } else { Scope::User };
        let pick = |given: &Option<PathBuf>,
                    default: &dyn Fn() -> Result<PathBuf, String>|
         -> Result<PathBuf, String> {
            match given {
                Some(path) => std::path::absolute(path)
                    .map_err(|e| format!("cannot resolve {}: {e}", path.display())),
                None => default(),
            }
        };
        let user = |name: &str, fallback: &str, windows: (&str, &str)| match platform {
            Platform::Windows => windows_base(env, windows.0, windows.1),
            Platform::MacOs | Platform::Linux => user_base(env, name, fallback),
        };
        let config_dir = pick(&overrides.config_dir, &|| match scope {
            Scope::System => system(platform, env, "/etc/rivulet", "/usr/local/etc/rivulet", ""),
            Scope::User => user("XDG_CONFIG_HOME", ".config", ("APPDATA", "")),
        })?;
        let state_dir = pick(&overrides.state_dir, &|| match scope {
            Scope::System => system(
                platform,
                env,
                "/var/lib/rivulet",
                "/usr/local/var/lib/rivulet",
                "state",
            ),
            Scope::User => user("XDG_STATE_HOME", ".local/state", ("LOCALAPPDATA", "state")),
        })?;
        let cache_dir = pick(&overrides.cache_dir, &|| match scope {
            Scope::System => system(
                platform,
                env,
                "/var/cache/rivulet",
                "/usr/local/var/cache/rivulet",
                "cache",
            ),
            Scope::User => user("XDG_CACHE_HOME", ".cache", ("LOCALAPPDATA", "cache")),
        })?;
        let runtime_dir = pick(&overrides.runtime_dir, &|| match scope {
            Scope::System => system_runtime(platform, env),
            Scope::User => user_runtime(platform, env),
        })?;
        Ok(Self {
            scope,
            config_file: config_dir.join(CONFIG_FILE),
            socket: socket(platform, env, &runtime_dir),
            config_dir,
            state_dir,
            cache_dir,
            runtime_dir,
        })
    }
}

impl Paths {
    /// Windows: keeps everyone but administrators out of the system's directory,
    /// which is in one where every user may create entries. Directories the
    /// caller chose are the caller's to protect.
    #[cfg(windows)]
    pub fn secure(&self) -> Result<(), crate::Failure> {
        let base =
            system(Platform::Windows, &ProcessEnv, "", "", "").map_err(crate::Failure::new)?;
        let dirs = [
            &self.config_dir,
            &self.state_dir,
            &self.cache_dir,
            &self.runtime_dir,
        ];
        if !dirs.iter().any(|dir| dir.starts_with(&base)) {
            return Ok(());
        }
        rivulet_windows::fs::secure_dir(&base)
            .map_err(|e| crate::Failure::new(format!("cannot protect {}: {e}", base.display())))
    }
    /// Unix: root's directories are in directories only root may write.
    #[cfg(unix)]
    pub fn secure(&self) -> Result<(), crate::Failure> {
        Ok(())
    }
}

/// Control sockets a client tries, in order, when none is given explicitly:
/// the invoking user's, then the system service's.
///
/// An overridden runtime directory names exactly one candidate.
pub fn socket_candidates(
    overrides: &Overrides,
    env: &dyn Env,
    root: bool,
    platform: Platform,
) -> Vec<PathBuf> {
    if let Some(dir) = &overrides.runtime_dir {
        let dir = std::path::absolute(dir).unwrap_or_else(|_| dir.clone());
        return vec![socket(platform, env, &dir)];
    }
    let user = if root {
        None
    } else {
        user_runtime(platform, env)
            .ok()
            .filter(|dir| !is_foreign(dir))
    };
    let mut found: Vec<PathBuf> = [user, system_runtime(platform, env).ok()]
        .into_iter()
        .flatten()
        .map(|dir| socket(platform, env, &dir))
        .collect();
    found.dedup();
    found
}

/// Whether another user made `dir`, whose socket would then get what is meant
/// for the kernel: `/tmp` is everyone's.
#[cfg(unix)]
fn is_foreign(dir: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    std::fs::symlink_metadata(dir).is_ok_and(|meta| meta.uid() != rivulet_control::current_user())
}
/// Only its user may make the pipe with that user's name.
#[cfg(windows)]
fn is_foreign(_: &Path) -> bool {
    false
}

/// Whether a control socket exists at `path` (or anything else).
#[cfg(unix)]
pub fn exists(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok()
}
/// Whether the control pipe exists, without opening it.
#[cfg(windows)]
pub fn exists(path: &Path) -> bool {
    rivulet_windows::fs::pipe_exists(path)
}

/// Whether the process runs with an effective UID of 0.
#[cfg(unix)]
pub fn is_root() -> bool {
    rustix::process::geteuid().is_root()
}
/// Whether the process runs elevated, or as a service.
#[cfg(windows)]
pub fn is_root() -> bool {
    rivulet_windows::user::is_elevated()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    struct Fake(HashMap<&'static str, &'static str>);
    impl Env for Fake {
        fn var(&self, name: &str) -> Option<OsString> {
            self.0.get(name).map(OsString::from)
        }
    }
    fn env(vars: &[(&'static str, &'static str)]) -> Fake {
        Fake(vars.iter().copied().collect())
    }
    fn p(s: &str) -> PathBuf {
        PathBuf::from(s)
    }

    #[cfg(unix)]
    #[test]
    fn user_defaults_follow_home() {
        let paths = Paths::resolve(
            &Overrides::default(),
            &env(&[("HOME", "/home/u"), ("XDG_RUNTIME_DIR", "/run/user/1000")]),
            false,
            Platform::Linux,
        )
        .unwrap();
        assert_eq!(paths.scope, Scope::User);
        assert_eq!(paths.config_file, p("/home/u/.config/rivulet/config.jsonc"));
        assert_eq!(paths.state_dir, p("/home/u/.local/state/rivulet"));
        assert_eq!(paths.cache_dir, p("/home/u/.cache/rivulet"));
        assert_eq!(paths.socket, p("/run/user/1000/rivulet/control.sock"));
    }

    #[cfg(unix)]
    #[test]
    fn xdg_variables_win_and_relative_ones_are_ignored() {
        let paths = Paths::resolve(
            &Overrides::default(),
            &env(&[
                ("HOME", "/home/u"),
                ("XDG_CONFIG_HOME", "/xdg/config"),
                ("XDG_STATE_HOME", "relative/state"),
                ("XDG_CACHE_HOME", "/xdg/cache"),
                ("XDG_RUNTIME_DIR", "/xdg/run"),
            ]),
            false,
            Platform::Linux,
        )
        .unwrap();
        assert_eq!(paths.config_dir, p("/xdg/config/rivulet"));
        assert_eq!(paths.state_dir, p("/home/u/.local/state/rivulet"));
        assert_eq!(paths.cache_dir, p("/xdg/cache/rivulet"));
        assert_eq!(paths.runtime_dir, p("/xdg/run/rivulet"));
    }

    #[cfg(unix)]
    #[test]
    fn macos_without_runtime_dir_uses_tmpdir() {
        let paths = Paths::resolve(
            &Overrides::default(),
            &env(&[("HOME", "/Users/u"), ("TMPDIR", "/var/folders/x/T/")]),
            false,
            Platform::MacOs,
        )
        .unwrap();
        assert_eq!(paths.runtime_dir, p("/var/folders/x/T/rivulet"));
        assert_eq!(paths.config_dir, p("/Users/u/.config/rivulet"));
    }

    #[cfg(unix)]
    #[test]
    fn in_a_shared_directory_each_user_has_their_own() {
        let e = env(&[("HOME", "/home/u"), ("TMPDIR", "/shared")]);
        let paths = Paths::resolve(&Overrides::default(), &e, false, Platform::Linux).unwrap();
        let mine = format!("/tmp/rivulet-{}", rivulet_control::current_user());
        assert_eq!(paths.runtime_dir, p(&mine));
        // Root's, unless root runs this.
        assert_eq!(is_foreign(Path::new("/")), !is_root());
    }

    #[cfg(unix)]
    #[test]
    fn root_uses_system_directories() {
        let e = env(&[("HOME", "/root"), ("XDG_CONFIG_HOME", "/ignored")]);
        let linux = Paths::resolve(&Overrides::default(), &e, true, Platform::Linux).unwrap();
        assert_eq!(linux.scope, Scope::System);
        assert_eq!(linux.config_file, p("/etc/rivulet/config.jsonc"));
        assert_eq!(linux.state_dir, p("/var/lib/rivulet"));
        assert_eq!(linux.cache_dir, p("/var/cache/rivulet"));
        assert_eq!(linux.socket, p("/run/rivulet/control.sock"));
        let mac = Paths::resolve(&Overrides::default(), &e, true, Platform::MacOs).unwrap();
        assert_eq!(mac.config_dir, p("/usr/local/etc/rivulet"));
        assert_eq!(mac.state_dir, p("/usr/local/var/lib/rivulet"));
        assert_eq!(mac.cache_dir, p("/usr/local/var/cache/rivulet"));
        assert_eq!(mac.socket, p("/var/run/rivulet/control.sock"));
    }

    #[cfg(windows)]
    #[test]
    fn windows_directories_and_pipes() {
        let e = env(&[
            ("ProgramData", r"C:\ProgramData"),
            ("APPDATA", r"C:\Users\u\AppData\Roaming"),
            ("LOCALAPPDATA", r"C:\Users\u\AppData\Local"),
        ]);
        let none = Overrides::default();
        let system = Paths::resolve(&none, &e, true, Platform::Windows).unwrap();
        assert_eq!(
            system.config_file,
            p(r"C:\ProgramData\Rivulet\config.jsonc")
        );
        assert_eq!(system.state_dir, p(r"C:\ProgramData\Rivulet\state"));
        assert_eq!(system.socket, p(r"\\.\pipe\rivulet"));
        let user = Paths::resolve(&none, &e, false, Platform::Windows).unwrap();
        assert_eq!(
            user.config_file,
            p(r"C:\Users\u\AppData\Roaming\Rivulet\config.jsonc")
        );
        assert_eq!(user.cache_dir, p(r"C:\Users\u\AppData\Local\Rivulet\cache"));
        let mine = format!(r"\\.\pipe\rivulet-{}", rivulet_control::current_user());
        assert_eq!(user.socket, p(&mine));
        assert_eq!(
            socket_candidates(&none, &e, false, Platform::Windows),
            [p(&mine), p(r"\\.\pipe\rivulet")]
        );
        // The default directory written out is still the default.
        let given = Overrides {
            runtime_dir: Some(system.runtime_dir),
            ..Overrides::default()
        };
        let same = Paths::resolve(&given, &e, false, Platform::Windows).unwrap();
        assert_eq!(same.socket, p(r"\\.\pipe\rivulet"));
        // Another one has its own pipe, whatever its case.
        let other = |dir: &str| {
            let given = Overrides {
                runtime_dir: Some(p(dir)),
                ..Overrides::default()
            };
            socket_candidates(&given, &e, false, Platform::Windows)
        };
        assert_eq!(other(r"C:\Run"), other(r"c:\run"));
        assert_ne!(other(r"C:\Run"), other(r"C:\Run2"));
    }

    #[cfg(unix)]
    #[test]
    fn overrides_need_no_environment() {
        let overrides = Overrides {
            config_dir: Some(p("/o/config")),
            state_dir: Some(p("/o/state")),
            cache_dir: Some(p("/o/cache")),
            runtime_dir: Some(p("/o/run")),
        };
        let paths = Paths::resolve(&overrides, &env(&[]), false, Platform::Linux).unwrap();
        assert_eq!(paths.config_file, p("/o/config/config.jsonc"));
        assert_eq!(paths.socket, p("/o/run/control.sock"));
        assert!(Paths::resolve(&Overrides::default(), &env(&[]), false, Platform::Linux).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn clients_try_the_user_socket_then_the_system_one() {
        let e = env(&[("HOME", "/home/u"), ("XDG_RUNTIME_DIR", "/run/user/1000")]);
        assert_eq!(
            socket_candidates(&Overrides::default(), &e, false, Platform::Linux),
            [
                p("/run/user/1000/rivulet/control.sock"),
                p("/run/rivulet/control.sock")
            ]
        );
        assert_eq!(
            socket_candidates(&Overrides::default(), &e, true, Platform::Linux),
            [p("/run/rivulet/control.sock")]
        );
        let overridden = Overrides {
            runtime_dir: Some(p("/o/run")),
            ..Overrides::default()
        };
        assert_eq!(
            socket_candidates(&overridden, &e, false, Platform::Linux),
            [p("/o/run/control.sock")]
        );
    }
}
