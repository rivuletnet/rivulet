//! Configuration fields of the AnyTLS outbound, named after sing-box's.
use crate::pool::IdleOptions;
use rivulet_core::component::SettingsError;
use rivulet_transport::{
    carrier::Server,
    settings::{Tls, tls::Requirement},
};
use serde::Deserialize;
use std::{fmt, time::Duration};

/// Validated AnyTLS outbound settings.
///
/// ```json
/// {
///   "server": "proxy.example.com",
///   "server_port": 443,
///   "password": "secret",
///   "idle_session_check_interval": "30s",
///   "idle_session_timeout": "30s",
///   "min_idle_session": 0,
///   "tls": { "enabled": true, "server_name": "proxy.example.com" }
/// }
/// ```
///
/// `server_port` defaults to 443. `password` is required. The idle
/// session fields default to sing-box's (check every 30 s, close sessions
/// idle for 30 s, keep none); a period or limit of 5 s or less means
/// 30 s, as in the official client. `client_metadata` replaces the software name
/// and version sent in the session settings (`client=`); an empty string
/// sends it empty, as sing-box does by default.
///
/// `tls` is the shared field ([`rivulet_transport::settings::tls`]); TLS is
/// always on and offers Chrome's ALPN (`h2`, `http/1.1`).
#[derive(Clone)]
pub struct Settings {
    /// The server.
    pub server: Server,
    /// The password.
    pub password: String,
    /// Idle session management.
    pub idle: IdleOptions,
    /// Replacement for the default `client=` value; empty sends it empty.
    pub client_metadata: Option<String>,
    /// TLS to the server.
    pub tls: Tls,
}

impl fmt::Debug for Settings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Settings")
            .field("server", &self.server)
            .field("idle", &self.idle)
            .field("client_metadata", &self.client_metadata)
            .field("tls", &self.tls)
            .finish_non_exhaustive()
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    server: String,
    server_port: Option<u16>,
    password: String,
    idle_session_check_interval: Option<String>,
    idle_session_timeout: Option<String>,
    min_idle_session: Option<usize>,
    client_metadata: Option<String>,
    tls: Option<serde_json::Value>,
}

/// Default period of the idle check and idle limit (sing-box's and the
/// official client's).
pub const DEFAULT_IDLE: Duration = Duration::from_secs(30);
/// Idle settings of this or less are taken as [`DEFAULT_IDLE`], as the
/// official client does.
pub const MIN_IDLE: Duration = Duration::from_secs(5);

fn error(path: &str, message: impl Into<String>) -> SettingsError {
    SettingsError {
        path: path.into(),
        message: message.into(),
    }
}

/// Parses `90s`, `500ms`, `5m` or `1h`.
fn duration(s: &str) -> Option<Duration> {
    let split = s.find(|c: char| !c.is_ascii_digit())?;
    let (number, unit) = s.split_at(split);
    let n: u64 = number.parse().ok()?;
    Some(match unit {
        "ms" => Duration::from_millis(n),
        "s" => Duration::from_secs(n),
        "m" => Duration::from_secs(n.checked_mul(60)?),
        "h" => Duration::from_secs(n.checked_mul(3600)?),
        _ => return None,
    })
}

impl Settings {
    /// Parses and validates the protocol fields of an outbound object
    /// (without `type`, `tag` and `detour`), reporting every problem found.
    pub fn from_json(value: &serde_json::Value) -> Result<Self, Vec<SettingsError>> {
        let raw = Raw::deserialize(value).map_err(|e| vec![error("", e.to_string())])?;
        let mut errors = Vec::new();
        let port = raw.server_port.unwrap_or(443);
        if port == 0 {
            errors.push(error("/server_port", "must be nonzero"));
        }
        let server = Server::parse(&raw.server, port)
            .map_err(|e| errors.push(error("/server", e)))
            .ok();
        if raw.password.is_empty() {
            errors.push(error("/password", "must be nonempty"));
        }
        let mut interval = |field: &str, text: Option<String>| match text.as_deref() {
            None | Some("") => DEFAULT_IDLE,
            Some(text) => match duration(text) {
                // As the official client: 5 s or less means the default.
                Some(d) if d <= MIN_IDLE => DEFAULT_IDLE,
                Some(d) => d,
                _ => {
                    errors.push(error(
                        &format!("/{field}"),
                        "expected a duration such as `30s` or `5m`",
                    ));
                    DEFAULT_IDLE
                }
            },
        };
        let check_interval = interval(
            "idle_session_check_interval",
            raw.idle_session_check_interval,
        );
        let timeout = interval("idle_session_timeout", raw.idle_session_timeout);
        if let Some(meta) = &raw.client_metadata
            && meta.contains(['\n', '\r'])
        {
            errors.push(error("/client_metadata", "must be one line"));
        }
        let tls = Tls::parse(
            raw.tls.as_ref(),
            "/tls",
            Requirement::Always("AnyTLS"),
            &mut errors,
        );
        if !errors.is_empty() {
            return Err(errors);
        }
        Ok(Self {
            server: server.expect("no errors"),
            password: raw.password,
            idle: IdleOptions {
                check_interval,
                timeout,
                min_idle: raw.min_idle_session.unwrap_or(0),
            },
            client_metadata: raw.client_metadata,
            tls: tls.expect("no errors"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rivulet_core::addr::{DomainName, Target};
    use serde_json::json;

    #[test]
    fn minimal_and_full() {
        let s = Settings::from_json(&json!({"server": "127.0.0.1", "password": "p"})).unwrap();
        assert_eq!(
            s.server.target(),
            Target::Socket("127.0.0.1:443".parse().unwrap())
        );
        assert_eq!(
            s.idle,
            IdleOptions {
                check_interval: DEFAULT_IDLE,
                timeout: DEFAULT_IDLE,
                min_idle: 0
            }
        );
        assert_eq!(s.client_metadata, None);
        assert!(!format!("{s:?}").contains("\"p\""));
        let s = Settings::from_json(&json!({
            "server": "Proxy.Example.com", "server_port": 8443, "password": "p",
            "idle_session_check_interval": "10s", "idle_session_timeout": "2m",
            "min_idle_session": 3, "client_metadata": "",
            "tls": {"enabled": true, "server_name": "anytls.test"}
        }))
        .unwrap();
        assert_eq!(
            s.server.target(),
            Target::Domain(DomainName::new("proxy.example.com").unwrap(), 8443)
        );
        assert_eq!(s.idle.check_interval, Duration::from_secs(10));
        let short = Settings::from_json(&json!({
            "server": "a", "password": "p",
            "idle_session_check_interval": "5s", "idle_session_timeout": "0s"
        }))
        .unwrap();
        assert_eq!(short.idle.check_interval, DEFAULT_IDLE);
        assert_eq!(short.idle.timeout, DEFAULT_IDLE);
        assert_eq!(s.idle.timeout, Duration::from_secs(120));
        assert_eq!(s.idle.min_idle, 3);
        assert_eq!(s.client_metadata.as_deref(), Some(""));
        assert_eq!(s.tls.server_name.as_deref(), Some("anytls.test"));
    }

    #[test]
    fn reports_every_error() {
        let errors = Settings::from_json(&json!({
            "server": "bad host", "server_port": 0, "password": "",
            "idle_session_check_interval": "1y", "idle_session_timeout": "soon",
            "client_metadata": "a\nb",
            "tls": {"enabled": false, "certificate": "nope"}
        }))
        .unwrap_err();
        let paths: Vec<_> = errors.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(
            paths,
            [
                "/server_port",
                "/server",
                "/password",
                "/idle_session_check_interval",
                "/idle_session_timeout",
                "/client_metadata",
                "/tls/enabled",
                "/tls/certificate"
            ]
        );
        for bad in [
            json!({"server": "a", "password": "p", "x": 1}),
            json!({"server": "a"}),
            json!({"server": "a", "password": "p", "tls": {"alpn": ["h2"]}}),
        ] {
            assert!(Settings::from_json(&bad).is_err(), "{bad}");
        }
    }
}
