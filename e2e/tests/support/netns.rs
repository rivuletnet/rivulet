//! Private network and filesystem for Linux system tests.
#![allow(unsafe_code)]
use std::{fs, process::Command, thread};

/// Runs `f` on a new thread with private network and mount namespaces,
/// private mount propagation and a tmpfs on `/etc`. Child processes
/// (the daemon, `curl`) inherit them.
pub fn isolated(resolv: &'static str, f: impl FnOnce() + Send + 'static) {
    spawn(resolv, f)
        .join()
        .unwrap_or_else(|e| std::panic::resume_unwind(e));
}

/// Starts a peer with its own resolver file and network routes.
pub fn spawn(resolv: &'static str, f: impl FnOnce() + Send + 'static) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        use rustix::{
            mount::{MountFlags, MountPropagationFlags, mount, mount_change},
            thread::{UnshareFlags, unshare_unsafe},
        };
        // SAFETY: the namespaces and private filesystem attributes apply
        // only to this thread, which exists to run this test.
        unsafe { unshare_unsafe(UnshareFlags::NEWNET | UnshareFlags::NEWNS) }.expect("unshare");
        mount_change(
            "/",
            MountPropagationFlags::PRIVATE | MountPropagationFlags::REC,
        )
        .expect("private mounts");
        mount("tmpfs", "/etc", "tmpfs", MountFlags::empty(), None).expect("tmpfs on /etc");
        fs::write("/etc/resolv.conf", resolv).unwrap();
        assert!(
            Command::new("ip")
                .args(["link", "set", "lo", "up"])
                .status()
                .unwrap()
                .success()
        );
        f();
    })
}
