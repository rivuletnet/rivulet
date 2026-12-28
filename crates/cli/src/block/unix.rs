//! Linux and macOS: the service manager keeps the rules for the service.
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;

#[cfg(target_os = "linux")]
use linux as system;
#[cfg(target_os = "macos")]
use macos as system;

use super::{Keeper, MARKER, blocked};
use crate::{
    Failure,
    upgrade::{SupervisorReply, SupervisorRequest},
};
use rivulet_tun::Block;
use std::{path::Path, process::Command, time::Duration};
pub(crate) use system::{inherited, takes_effect};
pub(super) use system::{keep, stop, unit};

/// Set by a service definition in which the service manager keeps the
/// rules: on macOS, the name of the Mach service.
pub(crate) const STORE: &str = "RIVULET_FD_STORE";

pub(super) fn runs(pid: u32) -> bool {
    use rustix::{io::Errno, process};
    i32::try_from(pid)
        .ok()
        .and_then(process::Pid::from_raw)
        .is_some_and(|pid| process::test_kill_process(pid) != Err(Errno::SRCH))
}

impl Keeper {
    /// Lets `command` inherit the hold.
    pub fn pass(&self, command: &mut Command) {
        // Those are for this process only.
        for name in ["LISTEN_PID", "LISTEN_FDS", "LISTEN_FDNAMES"] {
            command.env_remove(name);
        }
        system::pass(self.block.as_deref(), command);
    }
}

fn needs_root() -> Failure {
    Failure::new("block_when_down refuses traffic; lifting it needs root, run this with sudo")
}

/// Whether the rules go within `limit`.
fn gone(block: &Block, limit: Duration) -> bool {
    let deadline = std::time::Instant::now() + limit;
    loop {
        if !block.present().unwrap_or(false) {
            return true;
        }
        if std::time::Instant::now() > deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Lifts the rules although no kernel runs, for `rivulet cleanup`; `None`
/// without any, otherwise what that did to the service.
pub(crate) fn lift(
    runtime_dir: &Path,
    supervisor: Option<&crate::supervise::Status>,
) -> Result<Option<&'static str>, Failure> {
    let block = system::open(runtime_dir)
        .map_err(|e| Failure::new(format!("cannot read the firewall: {e}")))?;
    match block.present() {
        Ok(true) => {}
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            return match blocked(runtime_dir) {
                Some(_) => Err(needs_root()),
                None => Ok(None),
            };
        }
        // Without nftables there are no rules.
        Ok(false) | Err(_) => return Ok(None),
    }
    if system::release(&block, runtime_dir)? {
        return Ok(Some(
            "the service still runs; once it has a kernel up again, traffic is refused \
             when that one fails; stop the service to prevent it",
        ));
    }
    let stop = stop(supervisor.and_then(|s| s.unit.as_deref()));
    let mut words = stop.split(' ');
    let stopped = Command::new(words.next().expect("a program"))
        .args(words)
        .output();
    if gone(&block, Duration::from_secs(2))
        || system::insist(&stop) && gone(&block, Duration::from_secs(5))
    {
        let _ = std::fs::remove_file(runtime_dir.join(MARKER));
        return Ok(Some("the service did not answer and was stopped"));
    }
    let why = match stopped {
        Ok(output) => String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        Err(e) => e.to_string(),
    };
    Err(Failure::new(format!(
        "traffic is still refused (block_when_down) after `{stop}`: {why}; \
         it ends with the last rivulet process"
    )))
}

/// Asks the supervisor listening on `socket` to lift the rules.
fn ask(socket: &Path) -> std::io::Result<()> {
    use std::{
        io::{self, BufRead as _, Write as _},
        time::Duration,
    };
    let stream = std::os::unix::net::UnixStream::connect(socket)?;
    stream.set_read_timeout(Some(Duration::from_secs(3)))?;
    stream.set_write_timeout(Some(Duration::from_secs(3)))?;
    let mut request = serde_json::to_vec(&SupervisorRequest::Unblock)?;
    request.push(b'\n');
    (&stream).write_all(&request)?;
    let mut answer = String::new();
    io::BufReader::new(&stream).read_line(&mut answer)?;
    match serde_json::from_str(&answer)? {
        SupervisorReply::Unblocked => Ok(()),
        other => Err(io::Error::other(format!("{other:?}"))),
    }
}
