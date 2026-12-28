//! Restore macOS TCP autotuning limits after a multistream TUN run.

use crate::{guard, link::macos::mutation_lock};
use std::{
    fs,
    io::Write as _,
    os::unix::process::CommandExt as _,
    path::{Path, PathBuf},
    process::Command,
};

const RUN_DIR: &str = "/var/run";
const PREFIX: &str = "rivulet-ruler-tun-buffers-";
const KEYS: [&str; 2] = ["net.inet.tcp.autorcvbufmax", "net.inet.tcp.autosndbufmax"];
pub const LIMIT: u32 = 1 << 20;

fn sysctl(args: &[&str]) -> Result<String, String> {
    let output = Command::new("/usr/sbin/sysctl")
        .args(args)
        .process_group(0)
        .output()
        .map_err(|e| format!("sysctl: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "sysctl {}: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    String::from_utf8(output.stdout).map_err(|e| format!("sysctl output: {e}"))
}

fn set(values: [u32; 2]) -> Result<(), String> {
    let [receive, send] = values;
    sysctl(&[
        "-w",
        &format!("{}={receive}", KEYS[0]),
        &format!("{}={send}", KEYS[1]),
    ])?;
    Ok(())
}

fn saved() -> Result<impl Iterator<Item = (u32, PathBuf)>, String> {
    let entries = fs::read_dir(RUN_DIR).map_err(|e| format!("read {RUN_DIR}: {e}"))?;
    Ok(entries.flatten().filter_map(|entry| {
        let owner = entry
            .file_name()
            .to_str()?
            .strip_prefix(PREFIX)?
            .parse()
            .ok()?;
        Some((owner, entry.path()))
    }))
}

fn read_limits(text: &str) -> Result<[u32; 2], String> {
    text.split_whitespace()
        .map(str::parse::<u32>)
        .collect::<Result<Vec<_>, _>>()
        .ok()
        .and_then(|limits| limits.try_into().ok())
        .ok_or_else(|| "expected two TCP buffer limits".into())
}

fn restore(path: &Path) -> Result<(), String> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("read {}: {e}", path.display())),
    };
    set(read_limits(&text)?)?;
    fs::remove_file(path).map_err(|e| format!("remove {}: {e}", path.display()))
}

pub struct TunBuffers(PathBuf);

impl TunBuffers {
    pub fn start() -> Result<Self, String> {
        let lock = mutation_lock();
        if guard::stopping() {
            return Err("ruler is stopping".into());
        }
        if !rustix::process::geteuid().is_root() {
            return Err("TUN TCP buffer setup needs root".into());
        }
        if saved()?.next().is_some() {
            return Err("TCP buffer recovery pending; run sudo rivulet-ruler cleanup".into());
        }
        let original = sysctl(&["-n", KEYS[0], KEYS[1]])?;
        read_limits(&original)?;
        let path = Path::new(RUN_DIR).join(format!("{PREFIX}{}", std::process::id()));
        let save = |e| format!("save TCP buffer limits: {e}");
        let mut state = tempfile::NamedTempFile::new_in(RUN_DIR).map_err(save)?;
        state.write_all(original.as_bytes()).map_err(save)?;
        state.persist_noclobber(&path).map_err(|e| save(e.error))?;
        let buffers = Self(path);
        let result = set([LIMIT; 2]);
        drop(lock);
        result.map(|()| buffers)
    }

    pub fn finish(&self) -> Result<(), String> {
        let _lock = mutation_lock();
        restore(&self.0)
    }
}

impl Drop for TunBuffers {
    fn drop(&mut self) {
        if let Err(error) = self.finish() {
            eprintln!("restore TCP buffer limits: {error}");
        }
    }
}

pub fn cleanup(owned: &dyn Fn(u32) -> bool, removed: &mut guard::cleanup::Removed) {
    let _lock = mutation_lock();
    let entries = match saved() {
        Ok(entries) => entries,
        Err(error) => {
            removed.problems.push(error);
            return;
        }
    };
    for (_, path) in entries.filter(|(owner, _)| owned(*owner)) {
        match restore(&path) {
            Ok(()) => removed.directories.push(path),
            Err(error) => removed
                .problems
                .push(format!("restore {}: {error}", path.display())),
        }
    }
}
