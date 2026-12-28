//! Errors from the TUN device and the system network changes.
use std::{io, path::PathBuf};

/// Why a TUN device, or a change to the system's routing, DNS or firewall,
/// failed.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// The configuration is invalid for this platform.
    #[error("invalid TUN configuration: {0}")]
    InvalidConfig(String),
    /// The platform, or a requested feature, is not supported.
    #[error("{0} is not supported on this platform")]
    Unsupported(&'static str),
    /// The process lacks the privilege to create or configure the device.
    #[error(
        "changing network interfaces, routes, DNS or firewall rules requires root \
         (CAP_NET_ADMIN on Linux, an administrator on Windows); {operation} failed: {source}"
    )]
    PermissionDenied {
        /// The step that was refused.
        operation: &'static str,
        /// The underlying error.
        #[source]
        source: io::Error,
    },
    /// An interface with the requested name already exists.
    #[error("network interface {0} already exists")]
    AlreadyExists(String),
    /// The system already has a conflicting entry that Rivulet did not
    /// create, such as a route to the same prefix through another interface.
    #[error("{0}")]
    Conflict(String),
    /// Another running instance holds the change journal, so its changes are
    /// still in use and must not be reverted.
    #[error("the change journal {} is held by a running Rivulet", .0.display())]
    JournalInUse(PathBuf),
    /// The change belongs to a user, whose settings are out of reach until
    /// the user logs in.
    #[error("{0} failed: the user is not logged in")]
    UserAway(&'static str),
    /// An external command failed.
    #[error("`{command}` failed: {message}")]
    Command {
        /// The command line.
        command: String,
        /// Its exit status and error output.
        message: String,
    },
    /// A system call failed.
    #[error("{operation} failed: {source}")]
    Io {
        /// The step that failed.
        operation: &'static str,
        /// The underlying error.
        #[source]
        source: io::Error,
    },
}

impl Error {
    /// Classifies a system call failure, turning privilege errors into
    /// [`Error::PermissionDenied`].
    pub(crate) fn sys(operation: &'static str, source: impl Into<io::Error>) -> Self {
        let source = source.into();
        if source.kind() == io::ErrorKind::PermissionDenied {
            Self::PermissionDenied { operation, source }
        } else {
            Self::Io { operation, source }
        }
    }

    /// Returns a closure for `map_err` that calls [`Error::sys`].
    pub(crate) fn at<E: Into<io::Error>>(operation: &'static str) -> impl FnOnce(E) -> Self {
        move |source| Self::sys(operation, source)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refused() -> io::Error {
        #[cfg(unix)]
        return io::Error::from_raw_os_error(libc::EPERM);
        // `ERROR_ACCESS_DENIED`.
        #[cfg(not(unix))]
        return io::Error::from_raw_os_error(5);
    }

    #[test]
    fn privilege_errors_are_classified() {
        let eperm = refused();
        assert!(matches!(
            Error::sys("TUNSETIFF", eperm),
            Error::PermissionDenied { .. }
        ));
        #[cfg(unix)]
        assert!(matches!(
            Error::sys("open", io::Error::from_raw_os_error(libc::EACCES)),
            Error::PermissionDenied { .. }
        ));
        let einval = io::Error::from(io::ErrorKind::InvalidInput);
        assert!(matches!(Error::sys("open", einval), Error::Io { .. }));
    }

    #[test]
    fn permission_message_names_the_requirement() {
        let err = Error::sys("connect", refused());
        let text = err.to_string();
        assert!(text.contains("requires root"), "{text}");
        assert!(text.contains("connect"), "{text}");
    }
}
