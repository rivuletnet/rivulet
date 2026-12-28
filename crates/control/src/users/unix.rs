//! Users are their numeric ID.
#![allow(unsafe_code)]

use std::{ffi::CString, io, mem::MaybeUninit, ptr};

/// A system user.
pub type UserId = u32;

/// The effective user of this process.
pub fn current_user() -> UserId {
    rustix::process::geteuid().as_raw()
}

/// The user logged in at the console: the owner of `/dev/console`, which
/// macOS hands to whoever is at the login screen's other side. None when it
/// is root (nobody logged in, or the login window) or cannot be read.
pub fn console_user() -> Option<UserId> {
    let uid = rustix::fs::stat("/dev/console").ok()?.st_uid;
    (uid != 0).then_some(uid)
}

/// The user with a numeric ID.
pub fn user_by_id(id: u32) -> io::Result<UserId> {
    Ok(id)
}

/// The user ID of a system user name, from the system's user database
/// (`getpwnam_r`, so directory services on macOS count too).
pub fn resolve_user(name: &str) -> io::Result<UserId> {
    let c_name = CString::new(name).map_err(|_| io::ErrorKind::InvalidInput)?;
    let mut buf = vec![0u8; 1024];
    loop {
        let mut entry = MaybeUninit::<libc::passwd>::uninit();
        let mut result: *mut libc::passwd = ptr::null_mut();
        // SAFETY: every pointer is valid for the call: `c_name` is a
        // NUL-terminated string, `entry` has room for one passwd, `buf` is
        // writable for `buf.len()` bytes and `result` is a valid out pointer.
        // The returned strings point into `buf`, which we do not read.
        let code = unsafe {
            libc::getpwnam_r(
                c_name.as_ptr(),
                entry.as_mut_ptr(),
                buf.as_mut_ptr().cast(),
                buf.len(),
                &mut result,
            )
        };
        if code == libc::ERANGE && buf.len() < 1 << 20 {
            buf.resize(buf.len() * 2, 0);
            continue;
        }
        if code != 0 {
            return Err(io::Error::from_raw_os_error(code));
        }
        if result.is_null() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("no such user '{name}'"),
            ));
        }
        // SAFETY: getpwnam_r returned 0 with a non-null result, so it
        // initialized `entry` (and `result` points to it).
        return Ok(unsafe { entry.assume_init() }.pw_uid);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn root_and_unknown() {
        assert_eq!(resolve_user("root").unwrap(), 0);
        assert_eq!(
            resolve_user("rivulet-no-such-user").unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
        assert!(resolve_user("a\0b").is_err());
    }
}
