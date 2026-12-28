//! A kernel started by `rivulet supervise` stops when its supervisor dies,
//! however it dies: it gets SIGTERM and shuts down as on any SIGTERM,
//! reverting the TUN device, routes and DNS. Without this, a supervisor
//! killed with SIGKILL (by a test harness, or by hand) left its kernel
//! running with nobody to restart or stop it.
//!
//! Linux asks the kernel for a parent-death signal (`PR_SET_PDEATHSIG`);
//! macOS watches the parent's exit with kqueue (`EVFILT_PROC`,
//! `NOTE_EXIT`) on a thread that sleeps until then; Windows waits for the
//! parent's process object. All are armed after
//! the signal handlers are installed, and a supervisor that died before
//! the watch began is noticed right away.
#[cfg_attr(unix, path = "lifeline/unix.rs")]
#[cfg_attr(windows, path = "lifeline/windows.rs")]
mod imp;

pub(crate) use imp::exit_with;
