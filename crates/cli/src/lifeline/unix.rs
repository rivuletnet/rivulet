#![allow(unsafe_code)]
use crate::Failure;
use rustix::process::{Pid, Signal, getpid, getppid, kill_process};
use tracing::warn;

/// Sends SIGTERM to this process when `parent`, its parent, exits.
pub(crate) fn exit_with(parent: u32) -> Result<(), Failure> {
    let parent = i32::try_from(parent)
        .ok()
        .and_then(Pid::from_raw)
        .ok_or_else(|| Failure::new(format!("invalid supervisor process ID {parent}")))?;
    arm(parent).map_err(|e| Failure::new(format!("cannot watch the supervisor: {e}")))
}

/// The supervisor is gone: stop as on SIGTERM.
fn gone(parent: Pid) {
    // Signal first: standard error was a pipe to the supervisor, and
    // writing to it may fail now.
    let _ = kill_process(getpid(), Signal::TERM);
    warn!(
        "the supervisor (process {}) exited; stopping",
        parent.as_raw_nonzero()
    );
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn arm(parent: Pid) -> std::io::Result<()> {
    // The signal comes when the thread that started this process exits;
    // the supervisor starts its kernels from its main thread, which lives
    // as long as the supervisor.
    rustix::process::set_parent_process_death_signal(Some(Signal::TERM))?;
    // Reparented already: the supervisor died before this, and no signal
    // will come.
    if getppid() != Some(parent) {
        gone(parent);
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn arm(parent: Pid) -> std::io::Result<()> {
    use rustix::event::kqueue::{Event, EventFilter, EventFlags, ProcessEvents, kevent, kqueue};
    // Reparented already: the supervisor died before this, and its process
    // ID may since name another process.
    if getppid() != Some(parent) {
        gone(parent);
        return Ok(());
    }
    let queue = kqueue()?;
    let watch = Event::new(
        EventFilter::Proc {
            pid: parent,
            flags: ProcessEvents::EXIT,
        },
        EventFlags::ADD | EventFlags::ONESHOT,
        std::ptr::null_mut(),
    );
    // SAFETY: the only event watches a process, not a file descriptor, so
    // no descriptor has to outlive the queue.
    match unsafe { kevent(&queue, &[watch], &mut [] as &mut [Event; 0], None) } {
        Ok(_) => {}
        // Died just now.
        Err(rustix::io::Errno::SRCH) => {
            gone(parent);
            return Ok(());
        }
        Err(e) => return Err(e.into()),
    }
    std::thread::Builder::new()
        .name("supervisor-watch".into())
        .spawn(move || {
            loop {
                let mut fired = Vec::with_capacity(1);
                // SAFETY: as above, no file descriptor is watched.
                let waited = unsafe {
                    kevent(
                        &queue,
                        &[],
                        rustix::buffer::spare_capacity(&mut fired),
                        None,
                    )
                };
                match waited {
                    Ok(_) if !fired.is_empty() => return gone(parent),
                    Ok(_) | Err(rustix::io::Errno::INTR) => {}
                    Err(e) => {
                        warn!("cannot watch the supervisor any longer: {e}");
                        return;
                    }
                }
            }
        })?;
    Ok(())
}
