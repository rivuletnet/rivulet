//! Configuration fields of the Naive outbound, named after sing-box's.
use rivulet_core::{addr::DomainName, component::SettingsError};
use rivulet_transport::settings::{Tls, UdpOverTcp, tls};
use serde::Deserialize;
use std::{
    net::IpAddr,
    path::{Path, PathBuf},
};

/// Validated Naive outbound settings.
///
/// ```json
/// {
///   "server": "proxy.example.com",
///   "server_port": 443,
///   "username": "user",
///   "password": "secret",
///   "tls": {
///     "enabled": true,
///     "server_name": "proxy.example.com",
///     "certificate": "-----BEGIN CERTIFICATE-----\n..."
///   },
///   "udp_over_tcp": { "enabled": true, "version": 2 }
/// }
/// ```
///
/// `server_port` defaults to 443. `username` and `password` are optional
/// (without them no `proxy-authorization` is sent). `tls` is optional: TLS is
/// always on, so `enabled` may only be `true`. `server_name` defaults to
/// `server`; it is the TLS server name and the host the client presents in
/// HTTP/2 requests. `certificate` (a PEM string or an array of PEM lines) and
/// `certificate_path` add trusted CAs, for example a test CA, on top of the
/// Chrome root store; certificate verification cannot be turned off.
/// `udp_over_tcp` (off by default) carries UDP in a tunnel to sing-box's
/// special destination; only sing-box's server knows it.
///
/// A relative `certificate_path` is resolved against the directory of the
/// configuration file ([`BuildContext::base_dir`]), like local rule sets, and
/// read when the outbound is built. Validation never reads it: the factory
/// reports the file through `SettingsFactory::files` and checks its content
/// in `SettingsFactory::check_file`, so the engine reports a missing file
/// or one without PEM certificates at this field before building, for
/// relative and absolute paths alike, and rebuilds the outbound when the
/// file changes.
///
/// [`BuildContext::base_dir`]: rivulet_core::component::BuildContext::base_dir
#[derive(Clone, Debug)]
pub struct Settings {
    /// Where to connect: a domain resolved with the injected resolver, or an address.
    pub server: Server,
    /// Server port.
    pub server_port: u16,
    /// Use HTTP/3 CONNECT over QUIC instead of HTTP/2.
    pub quic: bool,
    /// Basic credentials, when configured.
    pub credentials: Option<(String, String)>,
    /// TLS server name and HTTP/2 host.
    pub server_name: String,
    /// Extra trusted CA certificates given inline (`tls.certificate`), in PEM.
    pub extra_ca_pem: Option<Vec<u8>>,
    /// File with more trusted CA certificates in PEM (`tls.certificate_path`)
    /// as configured; see [`Settings::certificates`].
    pub certificate_path: Option<PathBuf>,
    /// sing-box's UDP over TCP, when enabled.
    pub udp_over_tcp: Option<UdpOverTcp>,
}

/// A configured server address.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Server {
    /// A host name.
    Domain(DomainName),
    /// A literal address.
    Ip(IpAddr),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    server: String,
    server_port: Option<u16>,
    #[serde(default)]
    quic: bool,
    username: Option<String>,
    password: Option<String>,
    tls: Option<serde_json::Value>,
    udp_over_tcp: Option<serde_json::Value>,
}

/// Whether `pem` holds certificates usable as trusted CAs.
pub(crate) fn valid_pem(pem: &[u8]) -> bool {
    tls::valid_pem(pem)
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
        let server_port = raw.server_port.unwrap_or(443);
        if server_port == 0 {
            errors.push(error("/server_port", "must be nonzero"));
        }
        let credentials = match (raw.username, raw.password) {
            (None, None) => None,
            (Some(user), password) => {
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
        let tls = Tls::parse(
            raw.tls.as_ref(),
            "/tls",
            // The protocol is Chrome's own network stack, which refuses a bad
            // certificate. One that takes it would be unlike any real client.
            tls::Requirement::AlwaysVerified("Naive"),
            &mut errors,
        );
        let udp_over_tcp = raw
            .udp_over_tcp
            .as_ref()
            .and_then(|v| UdpOverTcp::parse(v, "/udp_over_tcp", &mut errors));
        if !errors.is_empty() {
            return Err(errors);
        }
        let tls = tls.expect("no errors");
        Ok(Self {
            server: server.expect("no errors"),
            server_port,
            quic: raw.quic,
            credentials,
            server_name: tls.server_name.unwrap_or_else(|| host.to_owned()),
            extra_ca_pem: tls.certificate_pem,
            certificate_path: tls.certificate_path,
            udp_over_tcp,
        })
    }

    /// Every extra trusted CA certificate in PEM: the inline ones, then the
    /// file's, with a relative `certificate_path` resolved against `base_dir`
    /// (the process working directory when `None`). `None` when neither is
    /// configured.
    pub fn certificates(&self, base_dir: Option<&Path>) -> Result<Option<Vec<u8>>, String> {
        Tls {
            server_name: None,
            certificate_pem: self.extra_ca_pem.clone(),
            certificate_path: self.certificate_path.clone(),
            insecure: false,
            reality: None,
        }
        .certificates(base_dir, "tls.certificate_path")
    }

    /// The `:authority` of requests to the proxy itself: the host, with the
    /// port unless it is 443 (as Chromium's URL canonicalization prints it).
    pub(crate) fn authority(&self) -> String {
        let host = if self.server_name.contains(':') {
            format!("[{}]", self.server_name)
        } else {
            self.server_name.clone()
        };
        if self.server_port == 443 {
            host
        } else {
            format!("{host}:{}", self.server_port)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn minimal_and_full() {
        let s = Settings::from_json(&json!({"server": "127.0.0.1"})).unwrap();
        assert_eq!(s.server, Server::Ip("127.0.0.1".parse().unwrap()));
        assert_eq!(s.server_port, 443);
        assert_eq!(s.authority(), "127.0.0.1");
        let s = Settings::from_json(&json!({
            "server": "Proxy.Example.com", "server_port": 8443,
            "username": "u", "password": "p",
            "tls": {"enabled": true, "server_name": "naive.test"}
        }))
        .unwrap();
        assert_eq!(s.authority(), "naive.test:8443");
        assert_eq!(s.credentials, Some(("u".into(), "p".into())));
        assert_eq!(s.udp_over_tcp, None);
    }

    #[test]
    fn udp_over_tcp() {
        let s = Settings::from_json(&json!({"server": "a", "udp_over_tcp": true})).unwrap();
        assert_eq!(s.udp_over_tcp, Some(UdpOverTcp { version: 2 }));
        let s = Settings::from_json(
            &json!({"server": "a", "udp_over_tcp": {"enabled": true, "version": 1}}),
        )
        .unwrap();
        assert_eq!(s.udp_over_tcp, Some(UdpOverTcp { version: 1 }));
        let s = Settings::from_json(&json!({"server": "a", "udp_over_tcp": {"enabled": false}}))
            .unwrap();
        assert_eq!(s.udp_over_tcp, None);
        let errors = Settings::from_json(
            &json!({"server": "a", "udp_over_tcp": {"enabled": true, "version": 3}}),
        )
        .unwrap_err();
        assert_eq!(errors[0].path, "/udp_over_tcp/version");
    }

    #[test]
    fn reports_every_error() {
        let errors = Settings::from_json(&json!({
            "server": "bad host", "server_port": 0, "username": "a:b",
            "tls": {"enabled": false, "certificate": "nope"}
        }))
        .unwrap_err();
        let paths: Vec<_> = errors.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(
            paths,
            [
                "/server",
                "/server_port",
                "/username",
                "/tls/enabled",
                "/tls/certificate"
            ]
        );
        assert!(Settings::from_json(&json!({"server": "a", "extra": 1})).is_err());
    }
}
