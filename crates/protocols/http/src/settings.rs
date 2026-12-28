//! Configuration fields of the HTTP proxy inbound.
use rivulet_core::component::SettingsError;
use serde::Deserialize;
use std::{
    fmt,
    net::{IpAddr, SocketAddr},
    time::Duration,
};

/// Handshake deadline when `handshake_timeout_ms` is not set.
pub const DEFAULT_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

/// Validated HTTP proxy inbound settings.
///
/// ```json
/// {
///   "listen": "127.0.0.1",
///   "listen_port": 8080,
///   "users": [{ "username": "alice", "password": "secret" }],
///   "handshake_timeout_ms": 10000
/// }
/// ```
///
/// `users` and `handshake_timeout_ms` are optional. With users configured,
/// every client must authenticate with `Proxy-Authorization: Basic`.
#[derive(Clone, Debug)]
pub struct Settings {
    /// Address to listen on; port 0 picks an ephemeral port.
    pub listen: SocketAddr,
    /// Accepted credentials; empty means no authentication.
    pub users: Vec<User>,
    /// Deadline for a client to complete the handshake.
    pub handshake_timeout: Duration,
}

/// One accepted username and password.
#[derive(Clone, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct User {
    /// Name reported to routing as the authenticated user.
    pub username: String,
    /// Secret compared in constant time.
    pub password: String,
}

impl fmt::Debug for User {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("User")
            .field("username", &self.username)
            .finish_non_exhaustive()
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    listen: IpAddr,
    listen_port: u16,
    #[serde(default)]
    users: Vec<User>,
    handshake_timeout_ms: Option<u64>,
}

fn error(path: impl Into<String>, message: impl Into<String>) -> SettingsError {
    SettingsError {
        path: path.into(),
        message: message.into(),
    }
}

impl Settings {
    /// Parses and validates the protocol fields of an inbound object (without
    /// `type` and `tag`), reporting every problem found.
    pub fn from_json(value: &serde_json::Value) -> Result<Self, Vec<SettingsError>> {
        let raw = Raw::deserialize(value).map_err(|e| vec![error("", e.to_string())])?;
        let mut errors = Vec::new();
        for (i, user) in raw.users.iter().enumerate() {
            // Basic credentials are `username:password`, split at the first colon.
            if user.username.is_empty() || user.username.contains(':') {
                errors.push(error(
                    format!("/users/{i}/username"),
                    "username must be nonempty and must not contain ':'",
                ));
            }
            if raw.users[..i].iter().any(|u| u.username == user.username) {
                errors.push(error(format!("/users/{i}/username"), "duplicate username"));
            }
        }
        let handshake_timeout = match raw.handshake_timeout_ms {
            None => DEFAULT_HANDSHAKE_TIMEOUT,
            Some(0) => {
                errors.push(error("/handshake_timeout_ms", "must be positive"));
                DEFAULT_HANDSHAKE_TIMEOUT
            }
            Some(ms) => Duration::from_millis(ms),
        };
        if !errors.is_empty() {
            return Err(errors);
        }
        Ok(Self {
            listen: SocketAddr::new(raw.listen, raw.listen_port),
            users: raw.users,
            handshake_timeout,
        })
    }
}

/// Compares secrets without an early exit on the first differing byte.
pub(crate) fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// Returns the user matching `Basic` credentials (`username:password`
/// before base64), if any.
pub(crate) fn authenticate_basic<'a>(users: &'a [User], credentials: &[u8]) -> Option<&'a User> {
    let colon = credentials.iter().position(|&b| b == b':')?;
    authenticate(users, &credentials[..colon], &credentials[colon + 1..])
}

/// Returns the matching user, if any.
fn authenticate<'a>(users: &'a [User], username: &[u8], password: &[u8]) -> Option<&'a User> {
    let mut found = None;
    for user in users {
        let name = constant_time_eq(user.username.as_bytes(), username);
        let secret = constant_time_eq(user.password.as_bytes(), password);
        if name && secret {
            found = Some(user);
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_minimal_and_full() {
        let s = Settings::from_json(&json!({"listen": "127.0.0.1", "listen_port": 1080})).unwrap();
        assert_eq!(s.listen, "127.0.0.1:1080".parse().unwrap());
        assert!(s.users.is_empty());
        assert_eq!(s.handshake_timeout, DEFAULT_HANDSHAKE_TIMEOUT);
        let s = Settings::from_json(&json!({
            "listen": "::1", "listen_port": 0,
            "users": [{"username": "a", "password": "b"}],
            "handshake_timeout_ms": 250
        }))
        .unwrap();
        assert_eq!(s.users.len(), 1);
        assert_eq!(s.handshake_timeout, Duration::from_millis(250));
        assert!(!format!("{s:?}").contains("\"b\""));
    }

    #[test]
    fn reports_every_problem() {
        let errors = Settings::from_json(&json!({
            "listen": "127.0.0.1", "listen_port": 1,
            "users": [
                {"username": "a:b", "password": ""},
                {"username": "a", "password": "b"},
                {"username": "a", "password": "c"}
            ],
            "handshake_timeout_ms": 0
        }))
        .unwrap_err();
        let paths: Vec<_> = errors.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(
            paths,
            [
                "/users/0/username",
                "/users/2/username",
                "/handshake_timeout_ms"
            ]
        );
        assert!(
            Settings::from_json(&json!({"listen": "127.0.0.1", "listen_port": 1, "x": 1})).is_err()
        );
        assert!(Settings::from_json(&json!({"listen": "nope", "listen_port": 1})).is_err());
    }

    #[test]
    fn authenticates() {
        let users = [User {
            username: "a".into(),
            password: "b".into(),
        }];
        assert!(authenticate(&users, b"a", b"b").is_some());
        assert!(authenticate(&users, b"a", b"c").is_none());
        assert!(authenticate(&users, b"b", b"b").is_none());
        assert!(authenticate_basic(&users, b"a:b").is_some());
        assert!(authenticate_basic(&users, b"ab").is_none());
    }
}
