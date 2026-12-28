//! The system's users, for deciding who may use the local control socket.
#[cfg_attr(unix, path = "users/unix.rs")]
#[cfg_attr(windows, path = "users/windows.rs")]
mod imp;

pub use imp::{UserId, console_user, current_user, resolve_user, user_by_id};
