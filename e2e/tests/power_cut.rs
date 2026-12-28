//! What a kernel said it kept is whole after the power is cut.
//!
//! The daemon's directories lie on an ext4 file system of their own, which
//! is shut down under it: what the system had not written yet is lost, as
//! with the power. Needs root, for the mounts.
//!
//! ```sh
//! cargo test -p rivulet-e2e --test power_cut \
//!     --config 'target."cfg(all())".runner="sudo -E"' -- --ignored
//! ```
#![cfg(target_os = "linux")]
// Shutting a file system down.
#![allow(unsafe_code)]

mod support;

use rustix::process::Signal;
use serde_json::json;
use std::{fs, os::fd::AsRawFd as _, path::Path, process::Command};
use support::*;

fn run(program: &str, args: &[&str]) {
    let out = Command::new(program).args(args).output().unwrap();
    assert!(
        out.status.success(),
        "{program} {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// A mounted ext4 file system in a file.
struct Disk(tempfile::TempDir);

impl Disk {
    fn new() -> Self {
        let disk = Self(tempfile::tempdir().unwrap());
        let image = fs::File::create(disk.0.path().join("image")).unwrap();
        image.set_len(64 << 20).unwrap();
        run("mkfs.ext4", &["-q", &disk.path("image")]);
        fs::create_dir(disk.0.path().join("m")).unwrap();
        disk.mount();
        disk
    }
    fn path(&self, name: &str) -> String {
        self.0.path().join(name).to_str().unwrap().into()
    }
    fn mount(&self) {
        run(
            "mount",
            &["-o", "loop", &self.path("image"), &self.path("m")],
        );
    }
    /// Loses what is not on the disk, except that names and sizes, which
    /// the file system writes every few seconds, just were (`names`).
    fn cut(&self, names: bool) {
        /// `EXT4_IOC_SHUTDOWN`: flushes the log first, or does not.
        const SHUTDOWN: libc::c_ulong = 0x8004_587d;
        let flags: u32 = if names { 1 } else { 2 };
        let root = fs::File::open(self.path("m")).unwrap();
        // SAFETY: the request reads the `u32` it is given.
        let done = unsafe { libc::ioctl(root.as_raw_fd(), SHUTDOWN as _, &raw const flags) };
        assert_eq!(done, 0, "{}", std::io::Error::last_os_error());
    }
}

impl Drop for Disk {
    fn drop(&mut self) {
        let _ = Command::new("umount").arg(self.path("m")).output();
    }
}

/// The files below `dir` that lost their content.
fn empty(dir: &Path, found: &mut Vec<String>) {
    for entry in fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        let kind = entry.file_type().unwrap();
        // What was not renamed into place yet is not used either.
        let name = entry.file_name().into_string().unwrap();
        let unused = name.contains(".tmp") || name.ends_with(".lock");
        if kind.is_dir() {
            empty(&entry.path(), found);
        } else if kind.is_file() && !unused && entry.metadata().unwrap().len() == 0 {
            found.push(entry.path().display().to_string());
        }
    }
}

#[test]
#[ignore = "requires root and mounts file systems"]
fn what_was_kept_is_whole_after_a_power_cut() {
    let nodes = http_server("http://192.0.2.1:8080#one\n");
    let rules = http_server(r#"{"version": 3, "rules": [{"domain": ["a.example"]}]}"#);
    let first = standard_profile(json!([]));
    let mut profile = first.clone();
    profile["subscriptions"] = json!([
        {"type": "remote", "name": "air", "download_detour": "direct", "url": format!("http://{nodes}/")},
    ]);
    profile["rule_sets"] = json!([
        {"name": "listed", "type": "remote", "format": "source", "url": format!("http://{rules}/")},
    ]);
    for names in [true, false] {
        let disk = Disk::new();
        let dir = tempfile::tempdir_in(disk.path("m")).unwrap();
        let mut daemon = Daemon::spawn_in(dir, &first.to_string(), &[]);
        daemon.wait_ready();
        // The start is long past.
        run("sync", &[]);
        let other = daemon.write_file("other.jsonc", &profile);
        daemon.ok(&[
            "profiles",
            "add",
            "other",
            "--file",
            other.to_str().unwrap(),
        ]);
        daemon.ok(&["profiles", "select", "other"]);
        wait_until("the first downloads", || {
            daemon.json(&["subscriptions", "list"])[0]["nodes"] == 1
                && daemon.json(&["rule-sets", "list"])[0]["items"]["domain"] == 1
        });

        disk.cut(names);
        daemon.signal(Signal::KILL);
        daemon.wait_exit(WAIT);
        run("umount", &[&disk.path("m")]);
        disk.mount();

        let mut lost = Vec::new();
        for dir in ["config", "state", "cache"] {
            empty(&daemon.path(dir), &mut lost);
        }
        assert!(lost.is_empty(), "names written: {names}: {lost:#?}");
        daemon.respawn(&[]);
        daemon.wait_ready();
        let kept = daemon.json(&["status"])["profile"]["name"].clone();
        assert!(kept == "other" || !names, "{kept}");
        daemon.signal(Signal::KILL);
        daemon.wait_exit(WAIT);
    }
}
