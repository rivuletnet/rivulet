//! Configuration fields of the Snell outbound. `server`, `server_port`,
//! `psk` and `version` are named after sing-box's snell outbound.
use rivulet_core::{addr::DomainName, component::SettingsError};
use serde::Deserialize;
use std::net::IpAddr;

/// Validated Snell outbound settings.
///
/// ```json
/// {
///   "server": "snell.example.com",
///   "server_port": 8443,
///   "psk": "REPLACE_ME",
///   "version": 6,
///   "mode": "default",
///   "reuse": true
/// }
/// ```
///
/// `server`, `server_port`, `psk` and `version` are required. `version` is 4,
/// 5 or 6; 4 and 5 share one wire format, so a v5 server is configured with
/// either. `mode` applies to version 6 only and must match the server's:
/// `default` (the default), `unshaped` or `unsafe-raw`. `reuse` (default
/// `true`) returns connections whose tunnel ended cleanly to an idle pool
/// for later tunnels. The PSK is used as its UTF-8 bytes; version 6 requires at
/// least 12 bytes, as the official server does. Obfuscation
/// (`obfs`) is not supported, so a server with obfuscation enabled cannot be
/// used.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    /// Where to connect: a domain or an address.
    pub server: Server,
    /// Server TCP port.
    pub server_port: u16,
    /// Pre-shared key.
    pub psk: String,
    /// Protocol version and, for v6, its mode.
    pub version: Version,
    /// Whether connections are reused.
    pub reuse: bool,
}

/// A configured server address.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Server {
    /// A host name.
    Domain(DomainName),
    /// A literal address.
    Ip(IpAddr),
}

/// The protocol version.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Version {
    /// Version 4 or 5 (identical TCP and UDP-over-TCP wire formats).
    V4,
    /// Version 6 in a mode.
    V6(Mode),
}

/// The v6 mode, which must match the server's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Shaped and encrypted (`default`).
    Default,
    /// Encrypted, not shaped (`unshaped`).
    Unshaped,
    /// Neither (`unsafe-raw`).
    UnsafeRaw,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    server: String,
    server_port: u16,
    psk: String,
    version: u8,
    mode: Option<String>,
    reuse: Option<bool>,
}

fn error(path: &str, message: impl Into<String>) -> SettingsError {
    SettingsError {
        path: path.into(),
        message: message.into(),
    }
}

impl Settings {
    /// Parses and validates the protocol fields of an outbound object
    /// (without `type`, `tag` and `detour`), reporting every problem found.
    pub fn from_json(value: &serde_json::Value) -> Result<Self, Vec<SettingsError>> {
        let raw = Raw::deserialize(value).map_err(|e| vec![error("", e.to_string())])?;
        let mut errors = Vec::new();
        let host = raw.server.trim_start_matches('[').trim_end_matches(']');
        let server = match host.parse::<IpAddr>() {
            Ok(ip) => Some(Server::Ip(ip)),
            Err(_) => match DomainName::new(host) {
                Ok(name) => Some(Server::Domain(name)),
                Err(e) => {
                    errors.push(error("/server", e));
                    None
                }
            },
        };
        if raw.server_port == 0 {
            errors.push(error("/server_port", "must be nonzero"));
        }
        if raw.psk.is_empty() {
            errors.push(error("/psk", "must not be empty"));
        }
        let mode = match raw.mode.as_deref() {
            None | Some("default") => Some(Mode::Default),
            Some("unshaped") => Some(Mode::Unshaped),
            Some("unsafe-raw") => Some(Mode::UnsafeRaw),
            Some(_) => {
                errors.push(error(
                    "/mode",
                    "expected \"default\", \"unshaped\" or \"unsafe-raw\"",
                ));
                None
            }
        };
        // The official v6 server refuses to start with a shorter PSK.
        if raw.version == 6 && !raw.psk.is_empty() && raw.psk.len() < 12 {
            errors.push(error("/psk", "version 6 requires at least 12 bytes"));
        }
        let version = match raw.version {
            4 | 5 => {
                if raw.mode.is_some() {
                    errors.push(error("/mode", "only version 6 has modes"));
                }
                Some(Version::V4)
            }
            6 => mode.map(Version::V6),
            _ => {
                errors.push(error("/version", "supported versions are 4, 5 and 6"));
                None
            }
        };
        if !errors.is_empty() {
            return Err(errors);
        }
        Ok(Self {
            server: server.expect("no errors"),
            server_port: raw.server_port,
            psk: raw.psk,
            version: version.expect("no errors"),
            reuse: raw.reuse.unwrap_or(true),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn minimal_and_full() {
        let s = Settings::from_json(&json!({
            "server": "127.0.0.1", "server_port": 1, "psk": "p", "version": 5
        }))
        .unwrap();
        assert_eq!(s.server, Server::Ip("127.0.0.1".parse().unwrap()));
        assert_eq!(s.version, Version::V4);
        assert!(s.reuse);
        let s = Settings::from_json(&json!({
            "server": "Snell.Example.com", "server_port": 8443, "psk": "placeholder-psk",
            "version": 6, "mode": "unsafe-raw", "reuse": false
        }))
        .unwrap();
        assert_eq!(s.version, Version::V6(Mode::UnsafeRaw));
        assert_eq!(
            s.server,
            Server::Domain(DomainName::new("snell.example.com").unwrap())
        );
        assert!(!s.reuse);
        let s = Settings::from_json(&json!({
            "server": "[::1]", "server_port": 1, "psk": "twelve-bytes", "version": 6
        }))
        .unwrap();
        assert_eq!(s.version, Version::V6(Mode::Default));
    }

    #[test]
    fn reports_every_error() {
        let errors = Settings::from_json(&json!({
            "server": "bad host", "server_port": 0, "psk": "", "version": 4, "mode": "default"
        }))
        .unwrap_err();
        let paths: Vec<_> = errors.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(paths, ["/server", "/server_port", "/psk", "/mode"]);
        let errors = Settings::from_json(&json!({
            "server": "a", "server_port": 1, "psk": "p", "version": 3, "mode": "fast"
        }))
        .unwrap_err();
        let paths: Vec<_> = errors.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(paths, ["/mode", "/version"]);
        for extra in [json!({"obfs": "http"}), json!({"server_port": "1"})] {
            let mut value = json!({"server": "a", "server_port": 1, "psk": "p", "version": 4});
            value
                .as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            assert!(Settings::from_json(&value).is_err());
        }
        assert!(Settings::from_json(&json!({"server": "a", "psk": "p", "version": 4})).is_err());
        let errors = Settings::from_json(&json!({
            "server": "a", "server_port": 1, "psk": "elevenbytes", "version": 6
        }))
        .unwrap_err();
        assert_eq!(errors[0].path, "/psk");
    }
}
