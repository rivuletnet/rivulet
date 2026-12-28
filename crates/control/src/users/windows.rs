//! Users are the text form of their security identifier.
use std::io;

/// A system user.
pub type UserId = String;

/// The user of this process.
pub fn current_user() -> UserId {
    // A process always has a readable token; an empty name matches nobody.
    rivulet_windows::user::current().unwrap_or_default()
}

/// The user at the computer's screen, or of a remote desktop session when
/// nobody is logged in there.
pub fn console_user() -> Option<UserId> {
    rivulet_windows::user::active()
}

/// Windows users have no numeric ID.
pub fn user_by_id(_: u32) -> io::Result<UserId> {
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        "Windows users have no numeric ID; give the name",
    ))
}

/// The user called `name`, as `user`, `computer\\user` or `domain\\user`.
pub fn resolve_user(name: &str) -> io::Result<UserId> {
    rivulet_windows::user::lookup(name)
}
