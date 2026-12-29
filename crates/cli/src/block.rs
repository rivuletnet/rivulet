//! `tun.block_when_down` around the kernel: who keeps the rules that refuse
//! traffic while no kernel runs, who lifts them, and who tells.
//!
//! The rules last as long as something the service manager keeps for the
//! service ([`rivulet_tun::Block`]), so they outlive the supervisor too, and
//! go when the service stops. On Linux that is a descriptor: the supervisor
//! opens it and gives systemd a duplicate (`FileDescriptorStoreMax` in the
//! unit); kernels, and a supervisor that replaces this one, inherit it,
//! named in `RIVULET_BLOCK_FD`. On macOS it is the queue of a Mach service
//! (`MachServices` in the job), which kernels find by its name. Other
//! systems have nothing like it, and there the setting has no effect.
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod unix;
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
mod unsupported;

#[cfg(any(target_os = "linux", target_os = "macos"))]
use unix as system;
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
use unsupported as system;

use rivulet_control::Reason;
use rivulet_tun::Block;
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

/// Set by a service definition in which the service manager keeps the
/// rules: on macOS, the name of the Mach service.
#[cfg(unix)]
pub(crate) const STORE: &str = "RIVULET_FD_STORE";

/// `inherited` is the hold a supervisor passed to this kernel. Call it once,
/// before anything else opens descriptors.
pub(crate) use system::{inherited, lift, takes_effect};
use tracing::warn;

/// In the runtime directory, for every user to read: why there is no network.
const MARKER: &str = "blocked.json";

/// That traffic is refused because no kernel runs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Blocked {
    /// Since when, in Unix milliseconds.
    pub since_ms: u64,
    /// The supervisor's process ID.
    pub supervisor: u32,
    /// Why, and what lifts it.
    pub details: Reason,
}

impl Blocked {
    pub fn text(&self) -> String {
        crate::output::reason(&self.details)
    }
}

/// Whether traffic is refused, as the supervisor using `runtime_dir` says.
pub(crate) fn blocked(runtime_dir: &Path) -> Option<Blocked> {
    let text = std::fs::read(runtime_dir.join(MARKER)).ok()?;
    let blocked: Blocked = serde_json::from_slice(&text).ok()?;
    // Killed, it leaves the file; the service manager starts another one soon.
    system::runs(blocked.supervisor).then_some(blocked)
}

/// The supervisor's hold on the rules.
pub(crate) struct Keeper {
    block: Option<Arc<Block>>,
    marker: PathBuf,
    /// The systemd unit or launchd job it runs in.
    pub unit: Option<String>,
}

impl Keeper {
    /// Takes over the rules of a supervisor before this one, if there are
    /// any. Call it before anything else opens descriptors.
    pub fn new(runtime_dir: &Path) -> Self {
        Self {
            block: system::keep(),
            marker: runtime_dir.join(MARKER),
            unit: system::unit(),
        }
    }

    /// Without rules, for tests.
    #[cfg(test)]
    pub fn none() -> Self {
        Self {
            block: None,
            marker: PathBuf::new(),
            unit: None,
        }
    }

    /// Whether traffic is refused now.
    pub fn blocks(&self) -> bool {
        self.block
            .as_ref()
            .is_some_and(|block| block.present().unwrap_or(false))
    }

    /// Lifts the rules. Whoever else holds them would do that by exiting,
    /// so a failure only delays it.
    pub fn lift(&self) {
        if let Some(block) = &self.block
            && let Err(e) = block.clear()
        {
            warn!("supervisor: cannot lift block_when_down: {e}");
        }
    }

    /// Tells the other users of the computer whether traffic is refused
    /// because no kernel runs.
    pub fn tell(&self, kernel_runs: bool, now_ms: u64) {
        if kernel_runs || !self.blocks() {
            let _ = std::fs::remove_file(&self.marker);
            return;
        }
        if self
            .marker
            .parent()
            .and_then(blocked)
            .is_some_and(|b| b.supervisor == std::process::id())
        {
            return;
        }
        let blocked = Blocked {
            since_ms: now_ms,
            supervisor: std::process::id(),
            details: Reason::block_daemon_down(format!(
                "`sudo {}`",
                system::stop(self.unit.as_deref())
            )),
        };
        let text = serde_json::to_vec(&blocked).expect("serializable");
        if let Err(e) = std::fs::write(&self.marker, text) {
            warn!("supervisor: cannot write {}: {e}", self.marker.display());
        }
    }
}
