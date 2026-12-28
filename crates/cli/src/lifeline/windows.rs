use crate::{Failure, signals::stop_self};
use rivulet_windows::{event::Watch, process::Process};
use tracing::warn;

/// Stops this process as a stop request does when `parent`, its parent,
/// exits.
pub(crate) fn exit_with(parent: u32) -> Result<(), Failure> {
    let failed = |e| Failure::new(format!("cannot watch the supervisor: {e}"));
    let gone = move || {
        stop_self();
        warn!("the supervisor (process {parent}) exited; stopping");
    };
    let own = Process::current()
        .and_then(|p| p.started())
        .map_err(failed)?;
    let started = match Process::open(parent) {
        // Its number may name a newer process by now.
        Ok(process) if process.started().map_err(failed)? <= own => process,
        _ => {
            gone();
            return Ok(());
        }
    };
    let watch = Watch::once(started.into(), gone).map_err(failed)?;
    // For as long as this process lives.
    std::mem::forget(watch);
    Ok(())
}
