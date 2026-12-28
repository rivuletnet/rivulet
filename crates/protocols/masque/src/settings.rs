use http::{
    HeaderMap, HeaderValue,
    header::AUTHORIZATION,
    uri::{Authority, PathAndQuery},
};
use rivulet_core::component::{Capabilities, SettingsError, UdpSupport};
use rivulet_transport::{
    carrier::Server,
    settings::{Tls, tls::Requirement},
    tunnel,
};
use serde::Deserialize;
use serde_json::Value;
use std::net::Ipv6Addr;

pub(crate) const MIN_MTU: usize = 1280;
const DEFAULT_PATH: &str = "/.well-known/masque/ip/*/*/";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw<'a> {
    server: &'a str,
    server_port: u16,
    username: &'a str,
    password: &'a str,
    host: Option<&'a str>,
    path: Option<&'a str>,
    quic: Option<bool>,
    mtu: Option<u16>,
    tls: Option<Value>,
}

pub(crate) struct Settings {
    pub(crate) server: Server,
    pub(crate) tls: Tls,
    pub(crate) quic: bool,
    pub(crate) authority: Authority,
    pub(crate) path: String,
    pub(crate) headers: HeaderMap,
    pub(crate) mtu: usize,
}

fn error(path: &str, message: &str) -> SettingsError {
    SettingsError {
        path: path.into(),
        message: message.into(),
    }
}

impl Settings {
    pub(crate) fn from_json(value: &Value) -> Result<Self, Vec<SettingsError>> {
        // A type error from serde can echo a numeric password verbatim.
        for field in ["username", "password"] {
            if !value.get(field).is_some_and(Value::is_string) {
                return Err(vec![error(
                    &format!("/{field}"),
                    "expected a Basic credential string",
                )]);
            }
        }
        let raw = Raw::deserialize(value).map_err(|e| vec![error("", &e.to_string())])?;
        let mut errors = Vec::new();
        if raw.server_port == 0 {
            errors.push(error("/server_port", "must be nonzero"));
        }
        let server = Server::parse(raw.server, raw.server_port)
            .map_err(|e| errors.push(error("/server", e)))
            .ok();
        if raw.username.is_empty()
            || raw.username.contains(':')
            || raw.username.chars().any(char::is_control)
        {
            errors.push(error(
                "/username",
                "expected a nonempty Basic username without colons or control characters",
            ));
        }
        if raw.password.is_empty() || raw.password.chars().any(char::is_control) {
            errors.push(error(
                "/password",
                "expected a nonempty password without control characters",
            ));
        }
        let mtu = raw.mtu.map_or(MIN_MTU, usize::from);
        if mtu < MIN_MTU {
            errors.push(error("/mtu", "expected 1280 to 65535"));
        }
        let path = expand(raw.path.unwrap_or(DEFAULT_PATH));
        if path.is_none() {
            errors.push(error(
                "/path",
                "expected an absolute CONNECT-IP path with only target and ipproto variables",
            ));
        }
        let tls = Tls::parse(
            raw.tls.as_ref(),
            "/tls",
            Requirement::Always("MASQUE"),
            &mut errors,
        );
        let authority = match raw.host {
            Some(text) => parse_authority(text),
            None => server.as_ref().zip(tls.as_ref()).and_then(|(server, tls)| {
                let mut host = tls
                    .server_name
                    .clone()
                    .unwrap_or_else(|| server.host_text());
                if host.parse::<Ipv6Addr>().is_ok() {
                    host = format!("[{host}]");
                }
                if server.port != 443 {
                    host = format!("{host}:{}", server.port);
                }
                parse_authority(&host)
            }),
        };
        if authority.is_none() && (raw.host.is_some() || errors.is_empty()) {
            errors.push(error(
                "/host",
                "expected a host with optional port and no user information",
            ));
        }
        if !errors.is_empty() {
            return Err(errors);
        }
        let mut headers = HeaderMap::new();
        headers.insert(AUTHORIZATION, tunnel::basic(raw.username, raw.password));
        headers.insert("capsule-protocol", HeaderValue::from_static("?1"));
        Ok(Self {
            server: server.expect("validated server"),
            tls: tls.expect("validated TLS"),
            quic: raw.quic.unwrap_or(true),
            authority: authority.expect("validated authority"),
            path: path.expect("validated path"),
            headers,
            mtu,
        })
    }

    pub(crate) fn capabilities(&self) -> Capabilities {
        Capabilities {
            tcp: true,
            udp: if self.quic {
                UdpSupport::Native
            } else {
                UdpSupport::OverStream
            },
            multiplexed: true,
            requires_privilege: false,
        }
    }
}

fn parse_authority(text: &str) -> Option<Authority> {
    let authority = text.parse::<Authority>().ok()?;
    let host = authority.host();
    if text.contains('@')
        || host.is_empty()
        || (text.len() != host.len() && authority.port_u16().is_none_or(|port| port == 0))
    {
        return None;
    }
    Server::parse(host, 443).ok()?;
    Some(authority)
}

// Full-tunnel templates have only two variables and both expand to "*".
fn expand(mut pattern: &str) -> Option<String> {
    let mut path = String::new();
    while let Some((before, rest)) = pattern.split_once('{') {
        path.push_str(before);
        let (expression, after) = rest.split_once('}')?;
        pattern = after;
        if let Some(names) = expression.strip_prefix(['?', '&']) {
            path.push(if path.contains('?') { '&' } else { '?' });
            for (i, name) in names.split(',').enumerate() {
                if !matches!(name, "target" | "ipproto") {
                    return None;
                }
                if i != 0 {
                    path.push('&');
                }
                path.push_str(name);
                path.push_str("=*");
            }
        } else if matches!(expression, "target" | "ipproto") {
            path.push('*');
        } else {
            return None;
        }
    }
    path.push_str(pattern);
    if !path.starts_with('/') || path.contains(['}', '#']) {
        return None;
    }
    path.parse::<PathAndQuery>().ok()?;
    Some(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn builds_a_tls_bound_full_tunnel_and_rejects_ambiguous_settings() {
        let mut raw = json!({
            "server":"2001:db8::1", "server_port":8443,
            "username":"guest", "password":"pass:word",
        });
        let s = Settings::from_json(&raw).unwrap();
        assert_eq!(s.authority, "[2001:db8::1]:8443");
        assert!(s.headers[AUTHORIZATION].is_sensitive());
        assert_eq!(s.path, DEFAULT_PATH);
        assert!(s.quic);
        raw["tls"] = json!({"server_name":"example.org"});
        raw["path"] = json!("/vpn{?target,ipproto}");
        let s = Settings::from_json(&raw).unwrap();
        assert_eq!(s.authority, "example.org:8443");
        assert_eq!(s.path, "/vpn?target=*&ipproto=*");
        let mut numeric = raw.clone();
        numeric["password"] = json!(87654321);
        let errors = Settings::from_json(&numeric).err().unwrap();
        assert!(!errors[0].message.contains("87654321"));
        for (field, value) in [
            ("host", json!("user@host")),
            ("host", json!("host:70000")),
            ("path", json!("/vpn/{secret}")),
            ("username", json!("u:ser")),
            ("mtu", json!(1200)),
            ("tls", json!({"enabled":false})),
        ] {
            let mut bad = raw.clone();
            bad[field] = value;
            assert!(Settings::from_json(&bad).is_err(), "{field}");
        }
    }
}
