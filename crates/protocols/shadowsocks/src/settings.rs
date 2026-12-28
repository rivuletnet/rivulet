//! Configuration fields of the Shadowsocks outbound, named after sing-box's
//! shadowsocks outbound.
use crate::key::{KeyError, Keys, Method};
use rivulet_core::component::SettingsError;
use rivulet_transport::{
    carrier::Server,
    obfs::{DEFAULT_HOST, Mode as ObfsMode, Obfs},
    settings::{
        Multiplex, Tls, Transport, UdpOverTcp,
        transport::{Headers, WebSocket},
    },
};
use serde::Deserialize;
use std::{fmt, sync::Arc};

/// Validated Shadowsocks outbound settings.
///
/// ```json
/// {
///   "server": "ss.example.com",
///   "server_port": 8388,
///   "method": "2022-blake3-aes-128-gcm",
///   "password": "REPLACE_ME_BASE64_KEY"
/// }
/// ```
///
/// All four fields are required. `method` is one of the 2022 methods
/// (`2022-blake3-aes-128-gcm`, `2022-blake3-aes-256-gcm`,
/// `2022-blake3-chacha20-poly1305`) or the AEAD methods (`aes-128-gcm`,
/// `aes-256-gcm`, `chacha20-ietf-poly1305`). For a 2022 method the password
/// is the base64 of a key of the method's length (16 or 32 bytes); a
/// multi-user server (AES methods only) takes the server's identity keys
/// and the user's key joined with `:`. `multiplex` is sing-box's
/// multiplexing (see `rivulet_transport::settings::multiplex`).
///
/// `udp_over_tcp` (off by default; `true` or `{"enabled": true, "version":
/// 2}`) carries UDP in a tunnel to sing-box's special destination instead
/// of UDP packets. `plugin` is `obfs-local` (simple-obfs) with
/// `plugin_opts` such as `obfs=http;obfs-host=www.example.com`; other
/// plugins are refused.
#[derive(Clone)]
pub struct Settings {
    /// Where to connect, TCP and UDP.
    pub server: Server,
    /// The method.
    pub method: Method,
    /// Keys derived from the password.
    pub keys: Arc<Keys>,
    /// sing-box's multiplexing, when enabled.
    pub multiplex: Option<Multiplex>,
    /// UDP over TCP, when enabled.
    pub udp_over_tcp: Option<UdpOverTcp>,
    /// The plugin, when configured.
    pub plugin: Option<Plugin>,
}

/// A supported SIP003 plugin, built in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Plugin {
    /// simple-obfs (`obfs-local`).
    Obfs(Obfs),
    /// v2ray-plugin: WebSocket, optionally over TLS, as a carrier of the
    /// shared transport layer.
    V2ray(V2rayPlugin),
}

/// v2ray-plugin's client settings, as the shared transport's.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct V2rayPlugin {
    /// Always `Transport::WebSocket`, with `Host` set.
    pub transport: Transport,
    /// TLS, with `tls`: the host is the server name, `cert` or `certRaw`
    /// an extra trusted certificate.
    pub tls: Option<Tls>,
    /// Each connection carries its stream as the only session of a
    /// Mux.Cool connection (`mux` other than 0, the default), as
    /// v2ray-plugin's server expects unless it runs with `mux=0`.
    pub mux: bool,
    /// Accepted options without effect here, for the component's remarks.
    pub ignored: Vec<&'static str>,
}

/// v2ray-plugin's default `host`.
pub const V2RAY_DEFAULT_HOST: &str = "cloudfront.com";

/// Splits SIP003 plugin options: `key=value` pairs separated by `;`, a
/// backslash escaping the next character. A key without `=` is a flag.
fn split_options(opts: &str) -> Result<Vec<(String, Option<String>)>, &'static str> {
    let mut out = Vec::new();
    let mut key = String::new();
    let mut value: Option<String> = None;
    let mut chars = opts.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                let next = chars.next().ok_or("nothing follows the final `\\`")?;
                value.as_mut().unwrap_or(&mut key).push(next);
            }
            '=' if value.is_none() => value = Some(String::new()),
            ';' => {
                if !key.is_empty() || value.is_some() {
                    out.push((std::mem::take(&mut key), value.take()));
                }
            }
            c => value.as_mut().unwrap_or(&mut key).push(c),
        }
    }
    if !key.is_empty() || value.is_some() {
        out.push((key, value));
    }
    Ok(out)
}

fn parse_plugin(name: &str, opts: Option<&str>, errors: &mut Vec<SettingsError>) -> Option<Plugin> {
    let options = match split_options(opts.unwrap_or("")) {
        Ok(options) => options,
        Err(e) => {
            errors.push(error("/plugin_opts", e));
            return None;
        }
    };
    match name {
        "obfs-local" | "simple-obfs" => parse_obfs(&options, errors),
        "v2ray-plugin" => parse_v2ray(&options, errors),
        _ => {
            errors.push(error(
                "/plugin",
                "unsupported plugin; `obfs-local` (simple-obfs) and `v2ray-plugin` are built in",
            ));
            None
        }
    }
}

fn parse_v2ray(
    options: &[(String, Option<String>)],
    errors: &mut Vec<SettingsError>,
) -> Option<Plugin> {
    let mut ok = true;
    let mut tls = false;
    let mut host = V2RAY_DEFAULT_HOST.to_owned();
    let mut path = "/".to_owned();
    let mut cert: Option<String> = None;
    let mut cert_raw: Option<String> = None;
    let mut mux = true;
    let mut ignored = Vec::new();
    let mut bad = |errors: &mut Vec<SettingsError>, message: String| {
        errors.push(error("/plugin_opts", message));
        ok = false;
    };
    for (key, value) in options {
        let value = value.as_deref().map(str::trim);
        match (key.trim(), value) {
            ("mode", Some("websocket")) | ("mode", None) => {}
            ("mode", Some(other)) => bad(
                errors,
                format!("v2ray-plugin mode `{other}` is not supported; only `websocket`"),
            ),
            ("tls", _) => tls = true,
            ("host", Some(v)) if !v.is_empty() => host = v.to_owned(),
            ("path", Some(v)) => {
                path = if v.starts_with('/') {
                    v.to_owned()
                } else {
                    format!("/{v}")
                }
            }
            ("cert", Some(v)) if !v.is_empty() => cert = Some(v.to_owned()),
            ("certRaw", Some(v)) if !v.is_empty() => cert_raw = Some(v.to_owned()),
            // v2ray-plugin's concurrency; this client opens one session per
            // connection, so only on (any count) or off (0) matters.
            ("mux", Some(v)) if v.parse::<u32>().is_ok() => mux = v != "0",
            // Logging and socket options of the plugin process itself.
            ("loglevel", _) => ignored.push("loglevel"),
            ("fastOpen", _) => ignored.push("fastOpen"),
            ("server", _) => bad(errors, "`server` is the plugin's server mode".into()),
            (other, _) => bad(
                errors,
                format!(
                    "unsupported v2ray-plugin option `{other}`; expected mode, tls, host, path, cert, certRaw or mux"
                ),
            ),
        }
    }
    if host.bytes().any(|b| b.is_ascii_control() || b == b' ') {
        bad(errors, "`host` must be a host name".into());
    }
    if !tls && (cert.is_some() || cert_raw.is_some()) {
        bad(errors, "`cert` and `certRaw` need `tls`".into());
    }
    let certificate_pem = cert_raw.map(|raw| {
        if raw.contains("-----BEGIN") {
            raw.into_bytes()
        } else {
            format!("-----BEGIN CERTIFICATE-----\n{raw}\n-----END CERTIFICATE-----\n").into_bytes()
        }
    });
    if let Some(pem) = &certificate_pem
        && !rivulet_transport::settings::tls::valid_pem(pem)
    {
        bad(errors, "`certRaw` is not a PEM certificate".into());
    }
    if !ok {
        return None;
    }
    let mut headers = Headers::new();
    headers.insert("Host".into(), vec![host.clone()]);
    Some(Plugin::V2ray(V2rayPlugin {
        transport: Transport::WebSocket(WebSocket {
            path,
            headers,
            max_early_data: 0,
            early_data_header_name: String::new(),
            ignored_headers: Vec::new(),
        }),
        tls: tls.then(|| Tls {
            server_name: Some(host),
            certificate_pem,
            certificate_path: cert.map(Into::into),
            insecure: false,
            reality: None,
        }),
        mux,
        ignored,
    }))
}

fn parse_obfs(
    options: &[(String, Option<String>)],
    errors: &mut Vec<SettingsError>,
) -> Option<Plugin> {
    let mut mode = None;
    let mut host = DEFAULT_HOST.to_owned();
    let mut uri = "/".to_owned();
    let mut ok = true;
    for (key, value) in options {
        let value = value.as_deref().unwrap_or("");
        match key.trim() {
            "obfs" => match value.trim() {
                "http" => mode = Some(ObfsMode::Http),
                "tls" => mode = Some(ObfsMode::Tls),
                _ => {
                    errors.push(error("/plugin_opts", "`obfs` must be `http` or `tls`"));
                    ok = false;
                }
            },
            "obfs-host" if !value.trim().is_empty() => host = value.trim().to_owned(),
            "obfs-uri" if value.trim().starts_with('/') => uri = value.trim().to_owned(),
            "obfs-uri" => {
                errors.push(error("/plugin_opts", "`obfs-uri` must start with `/`"));
                ok = false;
            }
            other => {
                errors.push(error(
                    "/plugin_opts",
                    format!("unsupported option `{other}`; expected obfs, obfs-host or obfs-uri"),
                ));
                ok = false;
            }
        }
    }
    if host.bytes().any(|b| b.is_ascii_control() || b == b' ') {
        errors.push(error("/plugin_opts", "`obfs-host` must be a host name"));
        ok = false;
    }
    let Some(mode) = mode else {
        if ok {
            errors.push(error(
                "/plugin_opts",
                "`obfs=http` or `obfs=tls` is required",
            ));
        }
        return None;
    };
    ok.then_some(Plugin::Obfs(Obfs { mode, host, uri }))
}

impl fmt::Debug for Settings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Settings")
            .field("server", &self.server)
            .field("method", &self.method)
            .field("multiplex", &self.multiplex)
            .finish_non_exhaustive()
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    server: String,
    server_port: u16,
    method: String,
    password: String,
    multiplex: Option<serde_json::Value>,
    udp_over_tcp: Option<serde_json::Value>,
    plugin: Option<String>,
    plugin_opts: Option<String>,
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
        let server = match Server::parse(&raw.server, raw.server_port) {
            Ok(server) => Some(server),
            Err(e) => {
                errors.push(error("/server", e));
                None
            }
        };
        if raw.server_port == 0 {
            errors.push(error("/server_port", "must be nonzero"));
        }
        let method = match raw.method.parse::<Method>() {
            Ok(method) => Some(method),
            Err(()) => {
                let names: Vec<_> = Method::ALL.iter().map(|m| m.name()).collect();
                errors.push(error(
                    "/method",
                    format!("unsupported method; expected one of {}", names.join(", ")),
                ));
                None
            }
        };
        let keys = method.and_then(|method| match Keys::new(method, &raw.password) {
            Ok(keys) => Some(keys),
            Err(KeyError(message)) => {
                errors.push(error("/password", message));
                None
            }
        });
        let multiplex = raw
            .multiplex
            .as_ref()
            .and_then(|value| Multiplex::parse(value, "/multiplex", &mut errors));
        let udp_over_tcp = raw
            .udp_over_tcp
            .as_ref()
            .and_then(|v| UdpOverTcp::parse(v, "/udp_over_tcp", &mut errors));
        let plugin = match raw.plugin.as_deref() {
            None | Some("") => {
                if raw.plugin_opts.as_deref().is_some_and(|o| !o.is_empty()) {
                    errors.push(error("/plugin_opts", "set without `plugin`"));
                }
                None
            }
            Some(name) => parse_plugin(name, raw.plugin_opts.as_deref(), &mut errors),
        };
        if multiplex.is_some() && udp_over_tcp.is_some() {
            // With multiplexing, UDP already goes in the sessions' streams.
            errors.push(error(
                "/udp_over_tcp",
                "cannot be enabled together with `multiplex`, which carries UDP itself",
            ));
        }
        if !errors.is_empty() {
            return Err(errors);
        }
        Ok(Self {
            server: server.expect("no errors"),
            method: method.expect("no errors"),
            keys: keys.expect("no errors"),
            multiplex,
            udp_over_tcp,
            plugin,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rivulet_core::addr::DomainName;
    use rivulet_transport::carrier::Host;
    use serde_json::json;

    #[test]
    fn accepts_every_method() {
        let s = Settings::from_json(&json!({
            "server": "SS.Example.com", "server_port": 8388,
            "method": "aes-256-gcm", "password": "placeholder"
        }))
        .unwrap();
        assert_eq!(
            s.server.host,
            Host::Domain(DomainName::new("ss.example.com").unwrap())
        );
        assert_eq!(s.server.port, 8388);
        assert_eq!(s.method, Method::Aes256Gcm);
        let s = Settings::from_json(&json!({
            "server": "[::1]", "server_port": 1,
            "method": "2022-blake3-aes-128-gcm",
            "password": "AAAAAAAAAAAAAAAAAAAAAA==:AQEBAQEBAQEBAQEBAQEBAQ=="
        }))
        .unwrap();
        assert_eq!(s.server.host, Host::Ip("::1".parse().unwrap()));
        assert_eq!(s.keys.identity_count(), 1);
    }

    #[test]
    fn multiplex() {
        let s = Settings::from_json(&json!({
            "server": "a", "server_port": 1, "method": "aes-128-gcm", "password": "p",
            "multiplex": {"enabled": true, "protocol": "smux", "padding": true}
        }))
        .unwrap();
        let multiplex = s.multiplex.unwrap();
        assert_eq!(
            multiplex.protocol,
            rivulet_transport::settings::MultiplexProtocol::Smux
        );
        assert!(multiplex.padding);
        let errors = Settings::from_json(&json!({
            "server": "a", "server_port": 1, "method": "aes-128-gcm", "password": "p",
            "multiplex": {"enabled": true, "protocol": "mux"}
        }))
        .unwrap_err();
        assert_eq!(errors[0].path, "/multiplex");
    }

    #[test]
    fn sip003_options_unescape() {
        assert_eq!(
            split_options(r"a=1;flag;b=x\;y\=z;;c=").unwrap(),
            [
                ("a".to_owned(), Some("1".to_owned())),
                ("flag".to_owned(), None),
                ("b".to_owned(), Some("x;y=z".to_owned())),
                ("c".to_owned(), Some(String::new())),
            ]
        );
        assert!(split_options("a=1\\").is_err());
    }

    #[test]
    fn v2ray_plugin() {
        let parse = |opts: &str| {
            Settings::from_json(&json!({
                "server": "a", "server_port": 1, "method": "aes-128-gcm", "password": "p",
                "plugin": "v2ray-plugin", "plugin_opts": opts
            }))
        };
        let Some(Plugin::V2ray(v)) = parse("").unwrap().plugin else {
            panic!("v2ray-plugin expected");
        };
        let Transport::WebSocket(ws) = &v.transport else {
            panic!("WebSocket expected");
        };
        assert_eq!(ws.path, "/");
        assert_eq!(ws.headers["Host"], [V2RAY_DEFAULT_HOST]);
        assert_eq!(v.tls, None);
        assert!(v.mux);
        let Some(Plugin::V2ray(v)) = parse("tls;host=cdn.example.com;path=ws;mux=0;mode=websocket")
            .unwrap()
            .plugin
        else {
            panic!("v2ray-plugin expected");
        };
        let Transport::WebSocket(ws) = &v.transport else {
            panic!("WebSocket expected");
        };
        assert_eq!(ws.path, "/ws");
        assert!(!v.mux);
        assert_eq!(ws.headers["Host"], ["cdn.example.com"]);
        let tls = v.tls.unwrap();
        assert_eq!(tls.server_name.as_deref(), Some("cdn.example.com"));
        assert_eq!(tls.certificate_path, None);
        for bad in [
            "mode=quic",
            "cert=ca.pem",
            "tls;certRaw=not-base64",
            "server",
            "tls;fast-open",
        ] {
            let errors = parse(bad).unwrap_err();
            assert_eq!(errors[0].path, "/plugin_opts", "{bad}");
        }
        let Some(Plugin::V2ray(v)) = parse("tls;cert=ca.pem").unwrap().plugin else {
            panic!("v2ray-plugin expected");
        };
        assert_eq!(v.tls.unwrap().certificate_path, Some("ca.pem".into()));
        let Some(Plugin::V2ray(v)) = parse("fastOpen;loglevel=none").unwrap().plugin else {
            panic!("v2ray-plugin expected");
        };
        assert_eq!(v.ignored, ["fastOpen", "loglevel"]);
    }

    #[test]
    fn plugin_and_udp_over_tcp() {
        let s = Settings::from_json(&json!({
            "server": "a", "server_port": 1, "method": "aes-128-gcm", "password": "p",
            "udp_over_tcp": true,
            "plugin": "obfs-local", "plugin_opts": "obfs=tls;obfs-host=www.example.com"
        }))
        .unwrap();
        assert_eq!(s.udp_over_tcp, Some(UdpOverTcp { version: 2 }));
        assert_eq!(
            s.plugin,
            Some(Plugin::Obfs(Obfs {
                mode: ObfsMode::Tls,
                host: "www.example.com".into(),
                uri: "/".into(),
            }))
        );
        let s = Settings::from_json(&json!({
            "server": "a", "server_port": 1, "method": "aes-128-gcm", "password": "p",
            "plugin": "obfs-local", "plugin_opts": "obfs=http;obfs-uri=/x"
        }))
        .unwrap();
        assert_eq!(
            s.plugin,
            Some(Plugin::Obfs(Obfs {
                mode: ObfsMode::Http,
                host: DEFAULT_HOST.into(),
                uri: "/x".into(),
            }))
        );
        assert_eq!(s.udp_over_tcp, None);
    }

    #[test]
    fn reports_every_error() {
        let errors = Settings::from_json(&json!({
            "server": "bad host", "server_port": 0, "method": "rc4-md5", "password": "x"
        }))
        .unwrap_err();
        let paths: Vec<_> = errors.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(paths, ["/server", "/server_port", "/method"]);
        let errors = Settings::from_json(&json!({
            "server": "a", "server_port": 1, "method": "2022-blake3-aes-256-gcm",
            "password": "AAAAAAAAAAAAAAAAAAAAAA=="
        }))
        .unwrap_err();
        assert_eq!(errors[0].path, "/password");
        assert!(
            errors[0].message.contains("32-byte"),
            "{}",
            errors[0].message
        );
        for extra in [
            json!({"plugin": "kcptun"}),
            json!({"plugin": "obfs-local"}),
            json!({"plugin": "obfs-local", "plugin_opts": "obfs=quic"}),
            json!({"plugin": "obfs-local", "plugin_opts": "obfs=http;fast-open"}),
            json!({"plugin_opts": "obfs=http"}),
            json!({"udp_over_tcp": {"enabled": true, "version": 3}}),
            json!({"multiplex": {"enabled": true}, "udp_over_tcp": true}),
            json!({"server_port": "1"}),
        ] {
            let mut value =
                json!({"server": "a", "server_port": 1, "method": "aes-128-gcm", "password": "p"});
            value
                .as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            assert!(Settings::from_json(&value).is_err());
        }
        assert!(
            Settings::from_json(&json!({"server": "a", "server_port": 1, "method": "aes-128-gcm"}))
                .is_err()
        );
    }
}
