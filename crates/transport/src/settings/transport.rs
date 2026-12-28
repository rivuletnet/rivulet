//! The `transport` field: the layer between TLS and the protocol. Field names
//! are sing-box's; a few fields sing-box lacks are Rivulet's own (marked
//! below).
//!
//! ```json
//! {
//!   "type": "ws",
//!   "path": "/ray",
//!   "headers": { "Host": "cdn.example.com" },
//!   "max_early_data": 2048,
//!   "early_data_header_name": "Sec-WebSocket-Protocol"
//! }
//! ```
//!
//! A protocol that embeds the field returns [`Transport::notes`] from its
//! factory's `SettingsFactory::notes`, so `rivulet config check` shows the
//! headers that are ignored.
//!
//! [`crate::carrier`] validates and builds the requested transport stack.
use super::{Listable, error, optional_duration, raw};
use rivulet_core::component::SettingsError;
use serde::Deserialize;
use std::{collections::BTreeMap, time::Duration};

/// HTTP headers in configuration order of names (sorted by name, since
/// JSON objects carry no order), each with one or more values.
pub type Headers = BTreeMap<String, Vec<String>>;

/// A validated `transport`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Transport {
    /// WebSocket.
    WebSocket(WebSocket),
    /// HTTPUpgrade: a WebSocket-like upgrade, then raw bytes.
    HttpUpgrade(HttpUpgrade),
    /// XHTTP over HTTP/2.
    Xhttp(Xhttp),
    /// gRPC ("gun"): one HTTP/2 stream per connection.
    Grpc(Grpc),
    /// sing-box's HTTP/2 transport. Only with TLS.
    Http(Http),
}

/// `ws` settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebSocket {
    /// Request path, starting with `/` (one is prepended if missing, like
    /// sing-box). Default `/`.
    pub path: String,
    /// Extra request headers; `Host` overrides the host.
    pub headers: Headers,
    /// Bytes of the first write sent in the handshake request; 0 turns
    /// early data off.
    pub max_early_data: u32,
    /// Header carrying the early data; empty appends it to the path
    /// (sing-box's form).
    pub early_data_header_name: String,
    /// Configured headers the handshake writes itself, left out: their
    /// JSON Pointers (see [`Transport::notes`]).
    pub ignored_headers: Vec<String>,
}

/// `httpupgrade` settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HttpUpgrade {
    /// `Host` of the request; empty uses a `Host` header, else the TLS
    /// server name or the server.
    pub host: String,
    /// Request path, starting with `/`. Default `/`.
    pub path: String,
    /// Extra request headers.
    pub headers: Headers,
    /// Send `Sec-WebSocket-Key` and `Sec-WebSocket-Version` like a real
    /// WebSocket handshake (Rivulet's own field, for Xray servers;
    /// sing-box's server refuses such requests). Default off.
    pub websocket_key: bool,
    /// Configured headers the handshake writes itself, left out: their
    /// JSON Pointers (see [`Transport::notes`]).
    pub ignored_headers: Vec<String>,
}

/// XHTTP request layout.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum XhttpMode {
    /// One request with REALITY, two with TLS, separate posts over h2c.
    #[default]
    Auto,
    /// One bidirectional POST.
    StreamOne,
    /// Separate upload POST and download GET.
    StreamUp,
    /// A series of numbered POSTs and one download GET.
    PacketUp,
}

/// XHTTP over HTTP/2. Upload and download share the same authority.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Xhttp {
    /// Authority override.
    pub host: String,
    /// Request path including any query string.
    pub path: String,
    /// Request layout.
    pub mode: XhttpMode,
    /// Additional end-to-end headers.
    pub headers: Headers,
    /// Omit the gRPC content type on streaming POSTs.
    pub no_grpc_header: bool,
}

/// `grpc` settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Grpc {
    /// Service name: the path is `/{service_name}/Tun`; a name starting
    /// with `/` is the whole path (Xray's rule).
    pub service_name: String,
    /// HTTP/2 PING after this long without reads; `None` disables it.
    pub idle_timeout: Option<Duration>,
    /// How long to wait for the PING's answer.
    pub ping_timeout: Option<Duration>,
    /// Send PINGs even without open streams.
    pub permit_without_stream: bool,
    /// Xray's `TunMulti` (Rivulet's own field; only Xray servers support it).
    pub multi_mode: bool,
    /// `user-agent` header (Rivulet's own field); `None` uses the default.
    pub user_agent: Option<String>,
}

/// `http` settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Http {
    /// Hosts to pick from at random per request; empty uses the server.
    pub host: Vec<String>,
    /// Request path, starting with `/`. Default `/`.
    pub path: String,
    /// Request method. Default `PUT`.
    pub method: String,
    /// Extra request headers.
    pub headers: Headers,
    /// HTTP/2 PING after this long without reads; `None` disables it.
    pub idle_timeout: Option<Duration>,
    /// How long to wait for the PING's answer.
    pub ping_timeout: Option<Duration>,
}

#[derive(Deserialize)]
#[serde(tag = "type", deny_unknown_fields)]
enum Raw {
    #[serde(rename = "ws")]
    WebSocket {
        path: Option<String>,
        headers: Option<BTreeMap<String, Listable>>,
        max_early_data: Option<u32>,
        early_data_header_name: Option<String>,
    },
    #[serde(rename = "httpupgrade")]
    HttpUpgrade {
        host: Option<String>,
        path: Option<String>,
        headers: Option<BTreeMap<String, Listable>>,
        websocket_key: Option<bool>,
    },
    #[serde(rename = "xhttp")]
    Xhttp {
        host: Option<String>,
        path: Option<String>,
        mode: Option<XhttpMode>,
        headers: Option<BTreeMap<String, Listable>>,
        no_grpc_header: Option<bool>,
    },
    #[serde(rename = "grpc")]
    Grpc {
        service_name: Option<String>,
        idle_timeout: Option<String>,
        ping_timeout: Option<String>,
        permit_without_stream: Option<bool>,
        multi_mode: Option<bool>,
        user_agent: Option<String>,
    },
    #[serde(rename = "http")]
    Http {
        host: Option<Listable>,
        path: Option<String>,
        method: Option<String>,
        headers: Option<BTreeMap<String, Listable>>,
        idle_timeout: Option<String>,
        ping_timeout: Option<String>,
    },
}

/// An HTTP token (RFC 9110), as header names and methods must be.
fn token(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
}

/// Printable ASCII without control characters, so a value cannot end
/// the header line early.
fn header_value(s: &str) -> bool {
    s.bytes().all(|b| b == b'\t' || (0x20..0x7f).contains(&b))
}

fn path(value: Option<String>, at: &str, errors: &mut Vec<SettingsError>) -> String {
    let path = value.unwrap_or_default();
    if !path.bytes().all(|b| (0x21..0x7f).contains(&b)) {
        errors.push(error(at, "must be printable ASCII without spaces"));
    }
    if path.starts_with('/') {
        path
    } else {
        format!("/{path}")
    }
}

/// Headers the WebSocket and HTTPUpgrade handshakes write themselves.
/// Configured ones are ignored (sing-box would write them twice), so
/// sing-box configurations that set them still load.
const UPGRADE_HEADERS: &[&str] = &[
    "Connection",
    "Upgrade",
    "Sec-WebSocket-Key",
    "Sec-WebSocket-Version",
    "Sec-WebSocket-Extensions",
];

fn headers(
    value: Option<BTreeMap<String, Listable>>,
    at: &str,
    reserved: &[&str],
    ignored: &mut Vec<String>,
    errors: &mut Vec<SettingsError>,
) -> Headers {
    let mut out = Headers::new();
    for (name, values) in value.unwrap_or_default() {
        let field = format!("{at}/{}", name.replace('~', "~0").replace('/', "~1"));
        if !token(&name) {
            errors.push(error(&field, "invalid header name"));
        }
        if reserved.iter().any(|r| r.eq_ignore_ascii_case(&name)) {
            ignored.push(field);
            continue;
        }
        let values = values.into_vec();
        if values.is_empty() {
            errors.push(error(&field, "needs at least one value"));
        }
        if !values.iter().all(|v| header_value(v)) {
            errors.push(error(&field, "header values must be printable ASCII"));
        }
        out.insert(name, values);
    }
    out
}

fn authority(s: &str) -> bool {
    !s.contains('@') && s.parse::<http::uri::Authority>().is_ok()
}

fn checked_path(p: Option<String>, at: &str, errors: &mut Vec<SettingsError>) -> String {
    let p = path(p, at, errors);
    if p.contains('#') || p.parse::<http::uri::PathAndQuery>().is_err() {
        errors.push(error(at, "invalid HTTP request path"));
    }
    p
}

fn h2_headers(
    h: Option<BTreeMap<String, Listable>>,
    at: &str,
    xhttp: bool,
    errors: &mut Vec<SettingsError>,
) -> Headers {
    let mut h = headers(h, at, &[], &mut Vec::new(), errors);
    for name in h.keys() {
        let key = name.to_ascii_lowercase();
        if matches!(
            key.as_str(),
            "host"
                | "connection"
                | "upgrade"
                | "content-length"
                | "transfer-encoding"
                | "keep-alive"
                | "proxy-connection"
                | "te"
                | "trailer"
        ) || (xhttp && matches!(key.as_str(), "referer" | "content-type"))
        {
            errors.push(error(at, format!("reserved HTTP/2 header: {name}")));
        }
    }
    h.retain(|_, v| !v.is_empty());
    h
}

impl Transport {
    /// Parses the field's value at JSON Pointer `path`, reporting problems
    /// to `errors`.
    pub fn parse(
        value: &serde_json::Value,
        path_: &str,
        errors: &mut Vec<SettingsError>,
    ) -> Option<Self> {
        let raw: Raw = raw(value, path_, errors)?;
        let start = errors.len();
        let at = |field: &str| format!("{path_}/{field}");
        let transport = match raw {
            Raw::WebSocket {
                path: p,
                headers: h,
                max_early_data,
                early_data_header_name,
            } => {
                let name = early_data_header_name.unwrap_or_default();
                if !name.is_empty() && !token(&name) {
                    errors.push(error(&at("early_data_header_name"), "invalid header name"));
                }
                let mut ignored_headers = Vec::new();
                Self::WebSocket(WebSocket {
                    path: path(p, &at("path"), errors),
                    headers: headers(
                        h,
                        &at("headers"),
                        UPGRADE_HEADERS,
                        &mut ignored_headers,
                        errors,
                    ),
                    ignored_headers,
                    max_early_data: max_early_data.unwrap_or(0),
                    early_data_header_name: name,
                })
            }
            Raw::HttpUpgrade {
                host,
                path: p,
                headers: h,
                websocket_key,
            } => {
                let host = host.unwrap_or_default();
                if !header_value(&host) || host.contains(' ') {
                    errors.push(error(&at("host"), "invalid host"));
                }
                let mut ignored_headers = Vec::new();
                Self::HttpUpgrade(HttpUpgrade {
                    host,
                    path: path(p, &at("path"), errors),
                    headers: headers(
                        h,
                        &at("headers"),
                        UPGRADE_HEADERS,
                        &mut ignored_headers,
                        errors,
                    ),
                    websocket_key: websocket_key.unwrap_or(false),
                    ignored_headers,
                })
            }
            Raw::Xhttp {
                host,
                path: p,
                mode,
                headers: h,
                no_grpc_header,
            } => {
                let host = host.unwrap_or_default();
                if !host.is_empty() && !authority(&host) {
                    errors.push(error(&at("host"), "invalid HTTP authority"));
                }
                Self::Xhttp(Xhttp {
                    host,
                    path: checked_path(p, &at("path"), errors),
                    mode: mode.unwrap_or_default(),
                    headers: h2_headers(h, &at("headers"), true, errors),
                    no_grpc_header: no_grpc_header.unwrap_or(false),
                })
            }
            Raw::Grpc {
                service_name,
                idle_timeout,
                ping_timeout,
                permit_without_stream,
                multi_mode,
                user_agent,
            } => {
                let service_name = service_name.unwrap_or_default();
                if service_name.contains(['?', '#'])
                    || !service_name.bytes().all(|b| (0x21..0x7f).contains(&b))
                {
                    errors.push(error(
                        &at("service_name"),
                        "must be printable ASCII without spaces",
                    ));
                }
                if user_agent.as_deref().is_some_and(|ua| !header_value(ua)) {
                    errors.push(error(&at("user_agent"), "must be printable ASCII"));
                }
                Self::Grpc(Grpc {
                    service_name,
                    idle_timeout: optional_duration(idle_timeout, &at("idle_timeout"), errors),
                    ping_timeout: optional_duration(ping_timeout, &at("ping_timeout"), errors),
                    permit_without_stream: permit_without_stream.unwrap_or(false),
                    multi_mode: multi_mode.unwrap_or(false),
                    user_agent,
                })
            }
            Raw::Http {
                host,
                path: p,
                method,
                headers: h,
                idle_timeout,
                ping_timeout,
            } => {
                let host = host.map(Listable::into_vec).unwrap_or_default();
                if host.iter().any(|h| !authority(h)) {
                    errors.push(error(&at("host"), "invalid host"));
                }
                let method = method.unwrap_or_else(|| "PUT".into());
                if !token(&method) || method == "CONNECT" {
                    errors.push(error(&at("method"), "invalid method"));
                }
                Self::Http(Http {
                    host,
                    path: checked_path(p, &at("path"), errors),
                    method,
                    headers: h2_headers(h, &at("headers"), false, errors),
                    idle_timeout: optional_duration(idle_timeout, &at("idle_timeout"), errors),
                    ping_timeout: optional_duration(ping_timeout, &at("ping_timeout"), errors),
                })
            }
        };
        (errors.len() == start).then_some(transport)
    }

    /// Remarks for `rivulet config check` (a protocol's
    /// [`SettingsFactory::notes`](rivulet_core::component::SettingsFactory::notes)):
    /// configured headers the handshake writes itself, which are ignored.
    pub fn notes(&self) -> Vec<SettingsError> {
        let ignored = match self {
            Self::WebSocket(ws) => &ws.ignored_headers,
            Self::HttpUpgrade(upgrade) => &upgrade.ignored_headers,
            Self::Xhttp(_) | Self::Grpc(_) | Self::Http(_) => return Vec::new(),
        };
        ignored
            .iter()
            .map(|path| {
                error(
                    path,
                    format!(
                        "ignored: the `{}` transport writes this header itself",
                        self.type_name()
                    ),
                )
            })
            .collect()
    }

    /// The configuration name of the transport type.
    pub fn type_name(&self) -> &'static str {
        match self {
            Self::WebSocket(_) => "ws",
            Self::HttpUpgrade(_) => "httpupgrade",
            Self::Grpc(_) => "grpc",
            Self::Xhttp(_) => "xhttp",
            Self::Http(_) => "http",
        }
    }

    /// Whether several proxy streams can share one underlying connection.
    pub fn multiplexed(&self) -> bool {
        matches!(self, Self::Grpc(_) | Self::Http(_) | Self::Xhttp(_))
    }

    /// Whether the transport works only over TLS.
    pub fn requires_tls(&self) -> bool {
        matches!(self, Self::Http(_))
    }

    /// The ALPN list the TLS layer offers under this transport: WebSocket
    /// and HTTPUpgrade only `http/1.1` (like Chrome's new WebSocket
    /// connections), the HTTP/2 transports Chrome's default.
    pub fn alpn(&self) -> &'static [&'static [u8]] {
        match self {
            Self::WebSocket(_) | Self::HttpUpgrade(_) => &[b"http/1.1"],
            Self::Xhttp(_) | Self::Grpc(_) | Self::Http(_) => &[b"h2", b"http/1.1"],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn parse(value: serde_json::Value) -> Result<Transport, Vec<String>> {
        let mut errors = Vec::new();
        match Transport::parse(&value, "/transport", &mut errors) {
            Some(t) if errors.is_empty() => Ok(t),
            _ => Err(errors.into_iter().map(|e| e.path).collect()),
        }
    }

    #[test]
    fn every_type_with_defaults() {
        let Transport::WebSocket(ws) = parse(json!({"type": "ws"})).unwrap() else {
            panic!()
        };
        assert_eq!(ws.path, "/");
        assert_eq!(ws.max_early_data, 0);
        let Transport::WebSocket(ws) = parse(json!({
            "type": "ws", "path": "ray", "headers": {"Host": "cdn.example.com", "X-A": ["1", "2"]},
            "max_early_data": 2048, "early_data_header_name": "Sec-WebSocket-Protocol"
        }))
        .unwrap() else {
            panic!()
        };
        assert_eq!(ws.path, "/ray");
        assert_eq!(ws.headers["X-A"], ["1", "2"]);
        assert_eq!(ws.early_data_header_name, "Sec-WebSocket-Protocol");
        assert!(matches!(
            parse(json!({"type": "httpupgrade", "host": "h.example.com"})).unwrap(),
            Transport::HttpUpgrade(HttpUpgrade { path, websocket_key: false, .. }) if path == "/"
        ));
        assert!(matches!(
            parse(json!({"type": "httpupgrade", "websocket_key": true})).unwrap(),
            Transport::HttpUpgrade(HttpUpgrade {
                websocket_key: true,
                ..
            })
        ));
        let Transport::Grpc(grpc) = parse(json!({
            "type": "grpc", "service_name": "TunService", "idle_timeout": "15s",
            "ping_timeout": "15s", "permit_without_stream": true, "multi_mode": true
        }))
        .unwrap() else {
            panic!()
        };
        assert_eq!(grpc.idle_timeout, Some(Duration::from_secs(15)));
        assert!(grpc.multi_mode && grpc.permit_without_stream);
        let http = parse(json!({"type": "http", "host": "a.example.com"})).unwrap();
        assert!(http.requires_tls());
        let Transport::Http(http) = http else {
            panic!()
        };
        assert_eq!(
            (http.host, http.method.as_str()),
            (vec!["a.example.com".to_owned()], "PUT")
        );
    }

    #[test]
    fn alpn_follows_the_transport() {
        assert_eq!(parse(json!({"type": "ws"})).unwrap().alpn(), [b"http/1.1"]);
        assert_eq!(
            parse(json!({"type": "grpc"})).unwrap().alpn(),
            [b"h2".as_slice(), b"http/1.1"]
        );
    }

    #[test]
    fn upgrade_headers_are_ignored_with_notes() {
        let mut errors = Vec::new();
        for kind in ["ws", "httpupgrade"] {
            let t = Transport::parse(
                &json!({"type": kind, "headers": {
                    "connection": "close", "Upgrade": "h2c", "Sec-WebSocket-Key": "k",
                    "Sec-WebSocket-Version": "8", "Sec-WebSocket-Extensions": "x",
                    "Sec-WebSocket-Protocol": "p", "User-Agent": "ua"
                }}),
                "/transport",
                &mut errors,
            )
            .unwrap();
            assert!(errors.is_empty(), "{errors:?}");
            let (headers, ignored) = match &t {
                Transport::WebSocket(ws) => (&ws.headers, &ws.ignored_headers),
                Transport::HttpUpgrade(u) => (&u.headers, &u.ignored_headers),
                _ => unreachable!(),
            };
            let kept: Vec<&str> = headers.keys().map(String::as_str).collect();
            assert_eq!(kept, ["Sec-WebSocket-Protocol", "User-Agent"]);
            assert_eq!(ignored.len(), 5);
            let notes = t.notes();
            assert_eq!(notes.len(), 5);
            assert_eq!(notes[0].path, "/transport/headers/Sec-WebSocket-Extensions");
            assert!(
                notes[0].message.contains(&format!("`{kind}` transport")),
                "{}",
                notes[0].message
            );
        }
        assert!(parse(json!({"type": "grpc"})).unwrap().notes().is_empty());
    }

    #[test]
    fn errors() {
        assert_eq!(parse(json!({"type": "quic"})).unwrap_err(), ["/transport"]);
        assert_eq!(
            parse(
                json!({"type":"xhttp","host":"bad@example.org","headers":{"CoNNection":"close"}})
            )
            .unwrap_err(),
            ["/transport/host", "/transport/headers"]
        );
        assert_eq!(
            parse(json!({"type":"http","path":"/path#fragment","headers":{"content-length":"5"}}))
                .unwrap_err(),
            ["/transport/path", "/transport/headers"]
        );
        assert_eq!(
            parse(json!({"type": "ws", "host": "x"})).unwrap_err(),
            ["/transport"]
        );
        assert_eq!(
            parse(json!({
                "type": "ws", "path": "/a b", "headers": {"Bad Name": "v", "X": "a\r\nb"},
                "early_data_header_name": "x y"
            }))
            .unwrap_err(),
            [
                "/transport/early_data_header_name",
                "/transport/path",
                "/transport/headers/Bad Name",
                "/transport/headers/X"
            ]
        );
        assert_eq!(
            parse(json!({"type": "ws", "headers": {"Bad Name": "v", "connection": "close"}}))
                .unwrap_err(),
            ["/transport/headers/Bad Name"]
        );
        assert_eq!(
            parse(json!({"type": "grpc", "idle_timeout": "15"})).unwrap_err(),
            ["/transport/idle_timeout"]
        );
        assert_eq!(
            parse(json!({"type": "http", "method": "P T", "host": [""]})).unwrap_err(),
            ["/transport/host", "/transport/method"]
        );
    }
}
