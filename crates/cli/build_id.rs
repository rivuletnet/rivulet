//! The build identifier, for the build scripts of what carries the kernel:
//! the `rivulet` command and the library in the phone apps (`crates/embed`).
use std::{env, path::Path, process::Command};

/// Paths whose changes go into the executable, relative to the workspace.
const SOURCES: [&str; 4] = ["crates", "Cargo.toml", "Cargo.lock", "rust-toolchain.toml"];

fn git(root: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new("git")
        // A status refresh must not rewrite the index we watch below.
        .env("GIT_OPTIONAL_LOCKS", "0")
        .arg("-C")
        .arg(root)
        .args(args)
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// `RIVULET_BUILD` when the build sets it; otherwise the version, the
/// commit and `.dirty` when the sources had uncommitted changes, such as
/// `0.0.0+3f2a9c1b7e44.dirty`; the version alone outside a git work tree.
pub fn build_id(root: &Path) -> String {
    println!("cargo::rerun-if-env-changed=RIVULET_BUILD");
    if let Ok(id) = env::var("RIVULET_BUILD")
        && !id.is_empty()
    {
        return id;
    }
    let version = env::var("CARGO_PKG_VERSION").unwrap();
    let Some(commit) = git(root, &["rev-parse", "--short=12", "HEAD"]) else {
        return version;
    };
    // Rerun when the commit or the sources change, so the dirty mark
    // follows the files compiled in.
    // Git resolves worktree-local and shared paths separately. Cargo
    // reruns the script on every build if a watched file is absent.
    for name in ["HEAD", "index", "packed-refs", "refs/heads"] {
        if let Some(path) = git(root, &["rev-parse", "--git-path", name]) {
            let path = root.join(path);
            if path.exists() {
                println!("cargo::rerun-if-changed={}", path.display());
            }
        }
    }
    for source in SOURCES {
        println!("cargo::rerun-if-changed={}", root.join(source).display());
    }
    let mut status = vec!["status", "--porcelain", "--untracked-files=no", "--"];
    status.extend(SOURCES);
    let dirty = git(root, &status).is_none_or(|s| !s.is_empty());
    format!("{version}+{commit}{}", if dirty { ".dirty" } else { "" })
}
