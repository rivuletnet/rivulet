//! Configuration fields of the HTTP proxy outbound, named after sing-box's
//! `http` outbound.
use rivulet_core::component::SettingsError;
use rivulet_transport::{
    carrier::Server,
    settings::{Tls, tls::Requirement},
};
use serde::Deserialize;
use std::fmt;

/// Validated HTTP proxy outbound settings.
///
/// ```json
/// {
///   "server": "proxy.example.com",
///   "server_port": 443,
///   "username": "alice",
///   "password": "secret",
///   "tls": { "enabled": true, "server_name": "proxy.example.com" }
/// }
/// ```
///
/// Only `server` is required. `server_port` defaults to 443 with TLS and 80
/// without. With `username` every `CONNECT` carries
/// `Proxy-Authorization: Basic`; `password` without `username` is an error.
///
/// `tls` is the shared field ([`rivulet_transport::settings::tls`]): off
/// unless `enabled` is `true`. With TLS the connection to the proxy uses the
/// kernel's Chrome profile and offers only `http/1.1` in ALPN.
#[derive(Clone)]
pub struct OutboundSettings {
    /// The proxy.
    pub server: Server,
    /// Username and password, when configured.
    pub credentials: Option<(String, String)>,
    /// TLS to the proxy, when enabled.
    pub tls: Option<Tls>,
}

impl fmt::Debug for OutboundSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OutboundSettings")
            .field("server", &self.server)
            .field("username", &self.credentials.as_ref().map(|(u, _)| u))
            .field("tls", &self.tls)
            .finish_non_exhaustive()
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    server: String,
    server_port: Option<u16>,
    username: Option<String>,
    password: Option<String>,
    tls: Option<serde_json::Value>,
}

fn error(path: &str, message: impl Into<String>) -> SettingsError {
    SettingsError {
        path: path.into(),
        message: message.into(),
    }
}

impl OutboundSettings {
    /// Parses and validates the protocol fields of an outbound object
    /// (without `type`, `tag` and `detour`), reporting every problem found.
    pub fn from_json(value: &serde_json::Value) -> Result<Self, Vec<SettingsError>> {
        let raw = Raw::deserialize(value).map_err(|e| vec![error("", e.to_string())])?;
        let mut errors = Vec::new();
        let tls = Tls::parse(raw.tls.as_ref(), "/tls", Requirement::Optional, &mut errors);
        let port = raw
            .server_port
            .unwrap_or(if tls.is_some() { 443 } else { 80 });
        if port == 0 {
            errors.push(error("/server_port", "must be nonzero"));
        }
        let server = Server::parse(&raw.server, port)
            .map_err(|e| errors.push(error("/server", e)))
            .ok();
        let credentials = match (raw.username, raw.password) {
            (None, None) => None,
            (Some(user), password) => {
                // Basic credentials are `username:password`, split at the
                // first colon.
                if user.is_empty() || user.contains(':') {
                    errors.push(error(
                        "/username",
                        "must be nonempty and must not contain ':'",
                    ));
                }
                Some((user, password.unwrap_or_default()))
            }
            (None, Some(_)) => {
                errors.push(error("/password", "requires username"));
                None
            }
        };
        if !errors.is_empty() {
            errors.sort_by_key(|e| field_order(&e.path));
            return Err(errors);
        }
        Ok(Self {
            server: server.expect("no errors"),
            credentials,
            tls,
        })
    }
}

/// Reports problems in the order the fields are documented.
fn field_order(path: &str) -> usize {
    ["/server_port", "/server", "/username", "/password", "/tls"]
        .iter()
        .position(|p| path.starts_with(p))
        .unwrap_or(usize::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rivulet_core::addr::{DomainName, Target};
    use serde_json::json;
    use std::path::PathBuf;

    #[test]
    fn minimal_and_full() {
        let s = OutboundSettings::from_json(&json!({"server": "127.0.0.1"})).unwrap();
        assert_eq!(
            s.server.target(),
            Target::Socket("127.0.0.1:80".parse().unwrap())
        );
        assert!(s.credentials.is_none() && s.tls.is_none());
        let s = OutboundSettings::from_json(&json!({
            "server": "Proxy.Example.com", "username": "alice", "password": "secret",
            "tls": {"enabled": true, "certificate_path": "ca.pem"}
        }))
        .unwrap();
        assert_eq!(
            s.server.target(),
            Target::Domain(DomainName::new("proxy.example.com").unwrap(), 443)
        );
        assert_eq!(s.credentials, Some(("alice".into(), "secret".into())));
        let tls = s.tls.as_ref().unwrap();
        assert_eq!(tls.certificate_path, Some(PathBuf::from("ca.pem")));
        assert!(!format!("{s:?}").contains("secret"));
        let s = OutboundSettings::from_json(&json!({
            "server": "[::1]", "server_port": 8443,
            "tls": {"enabled": false, "server_name": "ignored.example"}
        }))
        .unwrap();
        assert_eq!(
            s.server.target(),
            Target::Socket("[::1]:8443".parse().unwrap())
        );
        assert!(s.tls.is_none());
    }

    #[test]
    fn reports_every_problem() {
        let errors = OutboundSettings::from_json(&json!({
            "server": "bad host", "server_port": 0, "username": "a:b",
            "tls": {"enabled": true, "server_name": "bad name", "certificate": "nope"}
        }))
        .unwrap_err();
        let paths: Vec<_> = errors.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(
            paths,
            [
                "/server_port",
                "/server",
                "/username",
                "/tls/server_name",
                "/tls/certificate",
            ]
        );
        let errors =
            OutboundSettings::from_json(&json!({"server": "a", "password": "p"})).unwrap_err();
        assert_eq!(errors[0].path, "/password");
        for bad in [
            json!({"server": "a", "headers": {}}),
            json!({"server": "a", "path": "/"}),
            json!({"server": "a", "tls": {"enabled": true, "insecure": "yes"}}),
            json!({"server_port": 1}),
        ] {
            assert!(OutboundSettings::from_json(&bad).is_err(), "{bad}");
        }
    }
}
