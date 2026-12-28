//! launchd keeps the queue of a Mach service the rules belong to.
use super::{STORE, ask, needs_root};
use crate::{Failure, upgrade::SUPERVISOR_SOCKET};
use rivulet_tun::Block;
use std::{path::Path, process::Command, sync::Arc};

pub(crate) fn keep() -> Option<Arc<Block>> {
    let service = std::env::var(STORE).ok()?;
    Block::check_in(&service)
        .inspect_err(|e| eprintln!("rivulet: block_when_down is not available: {e}"))
        .ok()
        .map(Arc::new)
}

pub(crate) fn inherited(runtime_dir: &Path) -> Option<Arc<Block>> {
    attach(&std::env::var(STORE).ok()?, runtime_dir)
        .ok()
        .map(Arc::new)
}

/// A kernel has no use for the name if this process has none.
pub(super) fn pass(block: Option<&Block>, command: &mut Command) {
    if block.is_none() {
        command.env_remove(STORE);
    }
}

/// The rules as others than the supervisor change them.
fn attach(service: &str, runtime_dir: &Path) -> std::io::Result<Block> {
    let socket = runtime_dir.join(SUPERVISOR_SOCKET);
    Block::attach(service, move || ask(&socket))
}

/// The launchd job this process runs in.
pub(crate) fn unit() -> Option<String> {
    // launchd sets it to 0 for what is not a job.
    std::env::var("XPC_SERVICE_NAME")
        .ok()
        .filter(|name| name != "0")
}

/// The command that stops the service, and the rules with it.
pub(crate) fn stop(unit: Option<&str>) -> String {
    let label = unit.unwrap_or(crate::service::LABEL);
    format!("launchctl bootout system/{label}")
}

/// Whether `block_when_down` works in the system service running here: the
/// app keeps the definition of its own in its bundle.
pub(crate) fn takes_effect() -> bool {
    [crate::service::LABEL, crate::service::APP_LABEL]
        .iter()
        .any(|label| {
            Command::new("launchctl")
                .args(["print", &format!("system/{label}")])
                .output()
                .is_ok_and(|out| String::from_utf8_lossy(&out.stdout).contains(STORE))
        })
}

/// The rules as others than the supervisor see them.
pub(super) fn open(runtime_dir: &Path) -> std::io::Result<Block> {
    attach("", runtime_dir)
}

/// Lifts the rules: here anyone with the right can undo them; the network is
/// back before the supervisor answers.
pub(super) fn release(block: &Block, _: &Path) -> Result<bool, Failure> {
    if !crate::paths::is_root() {
        return Err(needs_root());
    }
    Ok(block.clear().is_ok())
}

/// launchd does not wait for the job to end after `stop`, and a hung
/// supervisor gets the whole `ExitTimeOut`: ends it at once.
pub(super) fn insist(stop: &str) -> bool {
    let job = stop.rsplit(' ').next().expect("a job");
    let _ = Command::new("launchctl")
        .args(["kill", "SIGKILL", job])
        .output();
    true
}
