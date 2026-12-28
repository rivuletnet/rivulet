//! systemd keeps a duplicate of the descriptor the rules belong to.
use super::{STORE, ask, gone};
use crate::{Failure, upgrade::SUPERVISOR_SOCKET};
use rivulet_tun::Block;
use rustix::{
    io::FdFlags,
    net::{
        AddressFamily, SendAncillaryBuffer, SendAncillaryMessage, SendFlags, SocketAddrUnix,
        SocketFlags, SocketType, sendmsg_addr, socket_with,
    },
};
use std::{
    io,
    mem::MaybeUninit,
    os::{
        fd::{AsRawFd as _, BorrowedFd, OwnedFd},
        unix::ffi::OsStrExt as _,
    },
    path::Path,
    process::Command,
    sync::Arc,
    time::Duration,
};

/// Names the descriptor to a child process.
const FD: &str = "RIVULET_BLOCK_FD";
/// The name systemd gives the descriptor back under.
const NAME: &str = "block";

pub(crate) fn keep() -> Option<Arc<Block>> {
    std::env::var_os(STORE)?;
    let block = match passed().or_else(stored) {
        Some(block) => block,
        None => {
            let made = Block::open().and_then(|block| {
                store(block.as_fd())?;
                Ok(block)
            });
            match made {
                Ok(block) => block,
                Err(e) => {
                    eprintln!("rivulet: block_when_down is not available: {e}");
                    return None;
                }
            }
        }
    };
    // For the kernels and the supervisor after this one.
    rustix::io::fcntl_setfd(block.as_fd(), FdFlags::empty()).ok()?;
    Some(Arc::new(block))
}

pub(crate) fn inherited(_: &Path) -> Option<Arc<Block>> {
    let block = passed()?;
    rustix::io::fcntl_setfd(block.as_fd(), FdFlags::CLOEXEC).ok()?;
    Some(Arc::new(block))
}

pub(super) fn pass(block: Option<&Block>, command: &mut Command) {
    if let Some(block) = block {
        command.env(FD, block.as_fd().as_raw_fd().to_string());
    }
}

fn passed() -> Option<Block> {
    take(std::env::var(FD).ok()?.parse().ok()?)
}

/// The descriptor systemd kept for a supervisor before this one
/// (`sd_listen_fds`).
fn stored() -> Option<Block> {
    let variable = |name| std::env::var(name).ok();
    let at = stored_at(
        &variable("LISTEN_PID")?,
        &variable("LISTEN_FDS")?,
        &variable("LISTEN_FDNAMES")?,
        std::process::id(),
    )?;
    take(at)
}

fn stored_at(pid: &str, count: &str, names: &str, me: u32) -> Option<i32> {
    if pid.parse() != Ok(me) {
        return None;
    }
    let at = names.split(':').position(|name| name == NAME)?;
    (at < count.parse().ok()?).then_some(3 + i32::try_from(at).ok()?)
}

fn take(raw: i32) -> Option<Block> {
    Block::from_fd(crate::inherit::take(raw)?)
        .inspect_err(|e| eprintln!("rivulet: descriptor {raw} keeps no traffic rules: {e}"))
        .ok()
}

/// Has systemd keep a duplicate of `fd` while the service is up
/// (`sd_pid_notify_with_fds`). Not watched for errors: a netlink
/// socket reports some that do not end it.
fn store(fd: BorrowedFd<'_>) -> io::Result<()> {
    let to = std::env::var_os("NOTIFY_SOCKET").ok_or(io::ErrorKind::NotFound)?;
    let address = match to.as_bytes() {
        [b'@', name @ ..] => SocketAddrUnix::new_abstract_name(name)?,
        path => SocketAddrUnix::new(path)?,
    };
    let socket: OwnedFd = socket_with(
        AddressFamily::UNIX,
        SocketType::DGRAM,
        SocketFlags::CLOEXEC,
        None,
    )?;
    let fds = [fd];
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut control = SendAncillaryBuffer::new(&mut space);
    control.push(SendAncillaryMessage::ScmRights(&fds));
    let message = format!("FDSTORE=1\nFDNAME={NAME}\nFDPOLL=0");
    sendmsg_addr(
        &socket,
        &address,
        &[io::IoSlice::new(message.as_bytes())],
        &mut control,
        SendFlags::empty(),
    )?;
    Ok(())
}

/// The systemd unit this process runs in.
pub(crate) fn unit() -> Option<String> {
    unit_in(&std::fs::read_to_string("/proc/self/cgroup").ok()?)
}

fn unit_in(cgroup: &str) -> Option<String> {
    cgroup
        .lines()
        .filter_map(|line| line.rsplit('/').next())
        .find(|name| name.ends_with(".service"))
        .map(Into::into)
}

/// The command that stops the service, and the rules with it.
pub(crate) fn stop(unit: Option<&str>) -> String {
    let unit = unit.unwrap_or("rivulet.service");
    format!("systemctl stop {unit}")
}

/// Whether `block_when_down` works in the system service installed here.
pub(crate) fn takes_effect() -> bool {
    std::fs::read_to_string(crate::service::SYSTEMD_UNIT).is_ok_and(|unit| unit.contains(STORE))
}

/// The rules as others than the supervisor see them.
pub(super) fn open(_: &Path) -> io::Result<Block> {
    Block::open()
}

/// Has the supervisor lift the rules, which belong to it; whether it did.
pub(super) fn release(block: &Block, runtime_dir: &Path) -> Result<bool, Failure> {
    let asked = ask(&runtime_dir.join(SUPERVISOR_SOCKET)).is_ok();
    Ok(asked && gone(block, Duration::from_secs(1)))
}

/// systemd waits for the service to end, and ends a hung one itself.
pub(super) fn insist(_: &str) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_unit_is_read_from_the_control_group() {
        for (cgroup, unit) in [
            (
                "0::/system.slice/rivulet.service\n",
                Some("rivulet.service"),
            ),
            ("12:pids:/system.slice/x.service\n0::/\n", Some("x.service")),
            ("0::/user.slice/user-1000.slice/session-2.scope\n", None),
        ] {
            assert_eq!(unit_in(cgroup).as_deref(), unit);
        }
    }

    #[test]
    fn a_stored_descriptor_is_found_by_its_name() {
        let at = stored_at;
        assert_eq!(at("7", "1", "block", 7), Some(3));
        assert_eq!(at("7", "2", "other:block", 7), Some(4));
        // For another process, or not there.
        assert_eq!(at("8", "1", "block", 7), None);
        assert_eq!(at("7", "1", "stored", 7), None);
        assert_eq!(at("7", "1", "other:block", 7), None);
    }
}
