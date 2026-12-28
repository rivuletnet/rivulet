//! Configuration fields of the SOCKS5 outbound, named after sing-box's
//! `socks` outbound.
use rivulet_core::{
    addr::{DomainName, Target},
    component::SettingsError,
};
use rivulet_transport::settings::UdpOverTcp;
use serde::Deserialize;
use std::{
    fmt,
    net::{IpAddr, SocketAddr},
};

/// Server port when `server_port` is not set.
pub const DEFAULT_PORT: u16 = 1080;

/// Validated SOCKS5 outbound settings.
///
/// ```json
/// {
///   "server": "proxy.example.com",
///   "server_port": 1080,
///   "version": "5",
///   "username": "alice",
///   "password": "secret",
///   "udp_over_tcp": { "enabled": true, "version": 2 }
/// }
/// ```
///
/// Only `server` is required. `server_port` defaults to 1080. `version` may
/// only be `"5"` (SOCKS4 and 4a are not supported). With `username` the
/// client offers username/password authentication (RFC 1929) next to no
/// authentication and the server chooses; `password` without `username` is
/// an error. `udp_over_tcp` (off by default) carries UDP over a `CONNECT`
/// stream instead of `UDP ASSOCIATE`; only sing-box servers support it.
#[derive(Clone, PartialEq, Eq)]
pub struct OutboundSettings {
    /// The server: a domain, which the lower dialer resolves, or an address.
    pub server: Target,
    /// Username and password, when configured.
    pub credentials: Option<(String, String)>,
    /// UDP over TCP, when enabled.
    pub udp_over_tcp: Option<UdpOverTcp>,
}

impl fmt::Debug for OutboundSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OutboundSettings")
            .field("server", &self.server)
            .field("username", &self.credentials.as_ref().map(|(u, _)| u))
            .field("udp_over_tcp", &self.udp_over_tcp)
            .finish_non_exhaustive()
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    server: String,
    server_port: Option<u16>,
    version: Option<String>,
    username: Option<String>,
    password: Option<String>,
    udp_over_tcp: Option<serde_json::Value>,
}

fn error(path: &str, message: impl Into<String>) -> SettingsError {
    SettingsError {
        path: path.into(),
        message: message.into(),
    }
}

/// Parses a `server` field: an IP address (IPv6 may be bracketed) or a host
/// name.
pub(crate) fn parse_server(server: &str, port: u16) -> Result<Target, String> {
    let host = server.trim_start_matches('[').trim_end_matches(']');
    match host.parse::<IpAddr>() {
        Ok(ip) => Ok(Target::Socket(SocketAddr::new(ip, port))),
        Err(_) => DomainName::new(host)
            .map(|name| Target::Domain(name, port))
            .map_err(str::to_owned),
    }
}

impl OutboundSettings {
    /// Parses and validates the protocol fields of an outbound object
    /// (without `type`, `tag` and `detour`), reporting every problem found.
    pub fn from_json(value: &serde_json::Value) -> Result<Self, Vec<SettingsError>> {
        let raw = Raw::deserialize(value).map_err(|e| vec![error("", e.to_string())])?;
        let mut errors = Vec::new();
        let port = raw.server_port.unwrap_or(DEFAULT_PORT);
        if port == 0 {
            errors.push(error("/server_port", "must be nonzero"));
        }
        let server = parse_server(&raw.server, port)
            .map_err(|e| errors.push(error("/server", e)))
            .ok();
        if let Some(version) = raw.version.as_deref()
            && version != "5"
        {
            errors.push(error("/version", "only SOCKS version \"5\" is supported"));
        }
        // RFC 1929 carries each field behind a one-byte length.
        let credentials = match (raw.username, raw.password) {
            (None, None) => None,
            (Some(user), password) => {
                let password = password.unwrap_or_default();
                if !(1..=255).contains(&user.len()) {
                    errors.push(error("/username", "must be 1 to 255 bytes"));
                }
                if password.len() > 255 {
                    errors.push(error("/password", "must be at most 255 bytes"));
                }
                Some((user, password))
            }
            (None, Some(_)) => {
                errors.push(error("/password", "requires username"));
                None
            }
        };
        let udp_over_tcp = raw
            .udp_over_tcp
            .as_ref()
            .and_then(|v| UdpOverTcp::parse(v, "/udp_over_tcp", &mut errors));
        if !errors.is_empty() {
            return Err(errors);
        }
        Ok(Self {
            server: server.expect("no errors"),
            credentials,
            udp_over_tcp,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn minimal_and_full() {
        let s = OutboundSettings::from_json(&json!({"server": "127.0.0.1"})).unwrap();
        assert_eq!(s.server, Target::Socket("127.0.0.1:1080".parse().unwrap()));
        assert_eq!(s.credentials, None);
        assert_eq!(s.udp_over_tcp, None);
        let s = OutboundSettings::from_json(&json!({
            "server": "Proxy.Example.com", "server_port": 7891, "version": "5",
            "username": "alice", "password": "secret", "udp_over_tcp": true
        }))
        .unwrap();
        assert_eq!(
            s.server,
            Target::Domain(DomainName::new("proxy.example.com").unwrap(), 7891)
        );
        assert_eq!(s.credentials, Some(("alice".into(), "secret".into())));
        assert_eq!(s.udp_over_tcp, Some(UdpOverTcp { version: 2 }));
        assert!(!format!("{s:?}").contains("secret"));
        let s = OutboundSettings::from_json(
            &json!({"server": "a", "udp_over_tcp": {"enabled": true, "version": 1}}),
        )
        .unwrap();
        assert_eq!(s.udp_over_tcp, Some(UdpOverTcp { version: 1 }));
        let s = OutboundSettings::from_json(&json!({"server": "[::1]", "username": "a"})).unwrap();
        assert_eq!(s.server, Target::Socket("[::1]:1080".parse().unwrap()));
        assert_eq!(s.credentials, Some(("a".into(), String::new())));
    }

    #[test]
    fn reports_every_problem() {
        let errors = OutboundSettings::from_json(&json!({
            "server": "bad host", "server_port": 0, "version": "4a",
            "username": "", "password": "x".repeat(256)
        }))
        .unwrap_err();
        let paths: Vec<_> = errors.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(
            paths,
            [
                "/server_port",
                "/server",
                "/version",
                "/username",
                "/password"
            ]
        );
        let errors =
            OutboundSettings::from_json(&json!({"server": "a", "password": "p"})).unwrap_err();
        assert_eq!(errors[0].path, "/password");
        let errors = OutboundSettings::from_json(
            &json!({"server": "a", "udp_over_tcp": {"enabled": true, "version": 3}}),
        )
        .unwrap_err();
        assert_eq!(errors[0].path, "/udp_over_tcp/version");
        for bad in [
            json!({"server": "a", "udp_over_tcp": 1}),
            json!({"server": "a", "network": "tcp"}),
            json!({"server_port": 1}),
        ] {
            assert!(OutboundSettings::from_json(&bad).is_err(), "{bad}");
        }
    }
}
