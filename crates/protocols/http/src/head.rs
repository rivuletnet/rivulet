//! Request and response heads: parsing, proxy targets and rewriting.
use crate::body::Framing;
use rivulet_core::addr::{DomainName, Target};
use std::net::{IpAddr, Ipv6Addr, SocketAddr};

/// Largest request or response head accepted.
pub(crate) const MAX_HEAD: usize = 64 * 1024;
/// Most header fields accepted in one head.
const MAX_HEADERS: usize = 256;

/// Why a request head was refused, with the status to answer it with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HeadError {
    /// 400: unparsable, unsupported target form or framing.
    BadRequest,
    /// 431: the head is too long or has too many fields.
    TooLarge,
}

/// One header field.
#[derive(Clone, Debug)]
pub(crate) struct Field {
    pub(crate) name: String,
    pub(crate) value: Vec<u8>,
}

/// A parsed proxy request head.
#[derive(Clone, Debug)]
pub(crate) struct Request {
    pub(crate) method: String,
    /// Minor HTTP version: 0 or 1.
    pub(crate) version: u8,
    pub(crate) fields: Vec<Field>,
    pub(crate) target: Target,
    /// For absolute-form requests: the authority to send as `Host` and the
    /// origin-form target. `None` for CONNECT.
    pub(crate) forward: Option<Forward>,
}

/// Where an absolute-form request goes and how to rewrite it.
#[derive(Clone, Debug)]
pub(crate) struct Forward {
    pub(crate) authority: String,
    pub(crate) path: String,
}

/// Header names never forwarded: hop-by-hop fields (RFC 9110 section 7.6.1)
/// and the proxy's own credentials. `Transfer-Encoding` stays because bodies
/// are passed through with their framing intact.
const HOP_BY_HOP: &[&str] = &[
    "connection",
    "keep-alive",
    "proxy-connection",
    "proxy-authorization",
    "proxy-authenticate",
    "te",
    "upgrade",
];

/// Returns the length of the request head at the start of `buf`, or `None`
/// if more bytes are needed. Fails as soon as the bytes cannot start a valid
/// head, so garbage is refused without waiting for the deadline.
pub(crate) fn request_len(buf: &[u8]) -> Result<Option<usize>, HeadError> {
    let mut headers = [httparse::EMPTY_HEADER; MAX_HEADERS];
    match httparse::Request::new(&mut headers).parse(buf) {
        Ok(httparse::Status::Complete(n)) => Ok(Some(n)),
        Ok(httparse::Status::Partial) if buf.len() < MAX_HEAD => Ok(None),
        Ok(httparse::Status::Partial) | Err(httparse::Error::TooManyHeaders) => {
            Err(HeadError::TooLarge)
        }
        Err(_) => Err(HeadError::BadRequest),
    }
}

/// Like [`request_len`] for a response head.
pub(crate) fn response_len(buf: &[u8]) -> Result<Option<usize>, ()> {
    let mut headers = [httparse::EMPTY_HEADER; MAX_HEADERS];
    match httparse::Response::new(&mut headers).parse(buf) {
        Ok(httparse::Status::Complete(n)) => Ok(Some(n)),
        Ok(httparse::Status::Partial) if buf.len() < MAX_HEAD => Ok(None),
        _ => Err(()),
    }
}

impl Request {
    /// Parses a complete head (as delimited by [`request_len`]).
    pub(crate) fn parse(head: &[u8]) -> Result<Self, HeadError> {
        let mut headers = [httparse::EMPTY_HEADER; MAX_HEADERS];
        let mut req = httparse::Request::new(&mut headers);
        match req.parse(head) {
            Ok(httparse::Status::Complete(_)) => {}
            Err(httparse::Error::TooManyHeaders) => return Err(HeadError::TooLarge),
            _ => return Err(HeadError::BadRequest),
        }
        let method = req.method.ok_or(HeadError::BadRequest)?.to_owned();
        let uri = req.path.ok_or(HeadError::BadRequest)?;
        let version = req.version.ok_or(HeadError::BadRequest)?;
        let fields = req
            .headers
            .iter()
            .map(|h| Field {
                name: h.name.to_owned(),
                value: h.value.to_owned(),
            })
            .collect();
        let (target, forward) = if method == "CONNECT" {
            (parse_authority(uri, None)?, None)
        } else {
            let (authority, path) = split_absolute(uri)?;
            let target = parse_authority(authority, Some(80))?;
            (
                target,
                Some(Forward {
                    authority: authority.to_owned(),
                    path,
                }),
            )
        };
        Ok(Self {
            method,
            version,
            fields,
            target,
            forward,
        })
    }

    /// Values of all fields named `name`.
    pub(crate) fn values<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a [u8]> + 'a {
        values(&self.fields, name)
    }

    /// Whether the client asked for a protocol upgrade (for example WebSocket).
    pub(crate) fn upgrade(&self) -> bool {
        self.values("upgrade").next().is_some()
            && has_token(values(&self.fields, "connection"), "upgrade")
    }

    /// Whether the client connection may carry another request after this
    /// one: HTTP/1.1 without `close`. HTTP/1.0 keep-alive is not supported.
    pub(crate) fn keep_alive(&self) -> bool {
        self.version == 1
            && !has_token(
                values(&self.fields, "connection").chain(values(&self.fields, "proxy-connection")),
                "close",
            )
    }

    /// The request body's framing (RFC 9112 section 6.3). A request with both
    /// `Transfer-Encoding` and `Content-Length`, or with a transfer coding
    /// other than a final `chunked`, is refused because its length would be
    /// ambiguous.
    pub(crate) fn framing(&self) -> Result<Framing, HeadError> {
        let codings: Vec<&[u8]> = self.values("transfer-encoding").collect();
        if !codings.is_empty() {
            if self.values("content-length").next().is_some() || !final_chunked(&codings) {
                return Err(HeadError::BadRequest);
            }
            return Ok(Framing::chunked());
        }
        match content_length(&self.fields) {
            Ok(Some(n)) => Ok(Framing::Length(n)),
            Ok(None) => Ok(Framing::EMPTY),
            Err(()) => Err(HeadError::BadRequest),
        }
    }

    /// Encodes the origin-form request sent to the target: `Host` is replaced
    /// by the request target's authority, hop-by-hop fields and any fields
    /// they name are removed, and `Connection: close` is added when the
    /// client connection ends after this exchange. An upgrade request keeps
    /// its `Upgrade` field and announces `Connection: Upgrade`.
    pub(crate) fn encode_forward(&self, close: bool) -> Vec<u8> {
        let forward = self.forward.as_ref().expect("absolute-form request");
        let upgrade = self.upgrade();
        let named = connection_tokens(&self.fields);
        let mut out = Vec::with_capacity(256);
        out.extend_from_slice(self.method.as_bytes());
        out.push(b' ');
        out.extend_from_slice(forward.path.as_bytes());
        out.extend_from_slice(if self.version == 1 {
            b" HTTP/1.1\r\n"
        } else {
            b" HTTP/1.0\r\n"
        });
        out.extend_from_slice(b"Host: ");
        out.extend_from_slice(forward.authority.as_bytes());
        out.extend_from_slice(b"\r\n");
        for field in &self.fields {
            let name = field.name.to_ascii_lowercase();
            let keep_upgrade = upgrade && name == "upgrade";
            if name == "host"
                || (!keep_upgrade && (HOP_BY_HOP.contains(&name.as_str()) || named.contains(&name)))
            {
                continue;
            }
            push_field(&mut out, &field.name, &field.value);
        }
        if upgrade {
            out.extend_from_slice(b"Connection: Upgrade\r\n");
        } else if close {
            out.extend_from_slice(b"Connection: close\r\n");
        }
        out.extend_from_slice(b"\r\n");
        out
    }
}

fn push_field(out: &mut Vec<u8>, name: &str, value: &[u8]) {
    out.extend_from_slice(name.as_bytes());
    out.extend_from_slice(b": ");
    out.extend_from_slice(value);
    out.extend_from_slice(b"\r\n");
}

/// What a response head says about the rest of the response.
#[derive(Debug)]
pub(crate) enum Response {
    /// A 1xx other than 101: forwarded as is; the final response follows.
    Interim(Vec<u8>),
    /// 101 Switching Protocols: forwarded as is; the connection becomes a
    /// tunnel.
    Switching(Vec<u8>),
    /// The final response: its rewritten head, how its body is framed
    /// (`None` means delimited by the server closing), and whether the
    /// server ends the connection after it.
    Final {
        head: Vec<u8>,
        framing: Option<Framing>,
        close: bool,
    },
}

impl Response {
    /// Parses a complete response head to a request with method `HEAD` when
    /// `head_request` is set. `close` adds `Connection: close` because the
    /// proxy ends the client connection after this response.
    pub(crate) fn parse(head: &[u8], head_request: bool, close: bool) -> Result<Self, ()> {
        let mut headers = [httparse::EMPTY_HEADER; MAX_HEADERS];
        let mut res = httparse::Response::new(&mut headers);
        if !matches!(res.parse(head), Ok(httparse::Status::Complete(_))) {
            return Err(());
        }
        let code = res.code.ok_or(())?;
        let version = res.version.ok_or(())?;
        match code {
            101 => return Ok(Self::Switching(head.to_vec())),
            100..=199 => return Ok(Self::Interim(head.to_vec())),
            _ => {}
        }
        let fields: Vec<Field> = res
            .headers
            .iter()
            .map(|h| Field {
                name: h.name.to_owned(),
                value: h.value.to_owned(),
            })
            .collect();
        let codings: Vec<&[u8]> = values(&fields, "transfer-encoding").collect();
        let framing = if head_request || code == 204 || code == 304 {
            Some(Framing::EMPTY)
        } else if !codings.is_empty() {
            final_chunked(&codings).then(Framing::chunked)
        } else {
            match content_length(&fields) {
                Ok(Some(n)) => Some(Framing::Length(n)),
                Ok(None) => None,
                Err(()) => return Err(()),
            }
        };
        let close = close
            || framing.is_none()
            || version == 0
            || has_token(values(&fields, "connection"), "close");
        let named = connection_tokens(&fields);
        let mut out = Vec::with_capacity(head.len() + 24);
        out.extend_from_slice(if version == 1 {
            b"HTTP/1.1 "
        } else {
            b"HTTP/1.0 "
        });
        out.extend_from_slice(code.to_string().as_bytes());
        out.push(b' ');
        out.extend_from_slice(res.reason.unwrap_or("").as_bytes());
        out.extend_from_slice(b"\r\n");
        for field in &fields {
            let name = field.name.to_ascii_lowercase();
            if matches!(
                name.as_str(),
                "connection" | "keep-alive" | "proxy-connection"
            ) || named.contains(&name)
                || (name == "content-length" && !codings.is_empty())
            {
                continue;
            }
            push_field(&mut out, &field.name, &field.value);
        }
        if close {
            out.extend_from_slice(b"Connection: close\r\n");
        }
        out.extend_from_slice(b"\r\n");
        Ok(Self::Final {
            head: out,
            framing,
            close,
        })
    }
}

fn values<'a>(fields: &'a [Field], name: &'a str) -> impl Iterator<Item = &'a [u8]> + 'a {
    fields
        .iter()
        .filter(move |f| f.name.eq_ignore_ascii_case(name))
        .map(|f| f.value.as_slice())
}

/// Comma-separated list elements, trimmed and lowercased.
fn tokens<'a>(values: impl Iterator<Item = &'a [u8]>) -> impl Iterator<Item = String> {
    values.flat_map(|v| {
        v.split(|&b| b == b',')
            .map(|t| String::from_utf8_lossy(t.trim_ascii()).to_ascii_lowercase())
            .filter(|t| !t.is_empty())
            .collect::<Vec<_>>()
    })
}

fn has_token<'a>(values: impl Iterator<Item = &'a [u8]>, token: &str) -> bool {
    tokens(values).any(|t| t == token)
}

/// Field names listed in `Connection`, which are hop-by-hop too.
fn connection_tokens(fields: &[Field]) -> Vec<String> {
    tokens(values(fields, "connection").chain(values(fields, "proxy-connection"))).collect()
}

fn final_chunked(codings: &[&[u8]]) -> bool {
    tokens(codings.iter().copied()).last().as_deref() == Some("chunked")
}

/// The single `Content-Length` value; repeated identical values are allowed.
fn content_length(fields: &[Field]) -> Result<Option<u64>, ()> {
    let mut length = None;
    for value in values(fields, "content-length") {
        for item in value.split(|&b| b == b',') {
            let item = item.trim_ascii();
            if item.is_empty() || !item.iter().all(u8::is_ascii_digit) {
                return Err(());
            }
            let n: u64 = std::str::from_utf8(item)
                .map_err(drop)?
                .parse()
                .map_err(drop)?;
            if length.is_some_and(|l| l != n) {
                return Err(());
            }
            length = Some(n);
        }
    }
    Ok(length)
}

/// Splits `http://authority/path?query` into the authority and the
/// origin-form target.
fn split_absolute(uri: &str) -> Result<(&str, String), HeadError> {
    let scheme_end = uri.find("://").ok_or(HeadError::BadRequest)?;
    if !uri[..scheme_end].eq_ignore_ascii_case("http") {
        return Err(HeadError::BadRequest);
    }
    let rest = &uri[scheme_end + 3..];
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, path) = rest.split_at(end);
    let path = path.split('#').next().unwrap_or("");
    let path = if path.starts_with('/') {
        path.to_owned()
    } else {
        format!("/{path}")
    };
    Ok((authority, path))
}

/// Parses `host[:port]`; `default_port` is used when the port is omitted and
/// `None` makes the port mandatory. User information is refused.
fn parse_authority(authority: &str, default_port: Option<u16>) -> Result<Target, HeadError> {
    if authority.contains('@') {
        return Err(HeadError::BadRequest);
    }
    let (host, port) = if let Some(rest) = authority.strip_prefix('[') {
        let (host, rest) = rest.split_once(']').ok_or(HeadError::BadRequest)?;
        let ip: Ipv6Addr = host.parse().map_err(|_| HeadError::BadRequest)?;
        let port = match rest {
            "" => None,
            _ => Some(rest.strip_prefix(':').ok_or(HeadError::BadRequest)?),
        };
        return Ok(Target::Socket(SocketAddr::new(
            ip.into(),
            parse_port(port, default_port)?,
        )));
    } else {
        match authority.split_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (authority, None),
        }
    };
    let port = parse_port(port, default_port)?;
    if let Ok(ip) = host.parse::<IpAddr>() {
        return Ok(Target::Socket(SocketAddr::new(ip, port)));
    }
    DomainName::new(host)
        .map(|name| Target::Domain(name, port))
        .map_err(|_| HeadError::BadRequest)
}

fn parse_port(port: Option<&str>, default_port: Option<u16>) -> Result<u16, HeadError> {
    let port = match port {
        None | Some("") => default_port.ok_or(HeadError::BadRequest)?,
        Some(p) if p.bytes().all(|b| b.is_ascii_digit()) => {
            p.parse().map_err(|_| HeadError::BadRequest)?
        }
        Some(_) => return Err(HeadError::BadRequest),
    };
    if port == 0 {
        return Err(HeadError::BadRequest);
    }
    Ok(port)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn domain(name: &str, port: u16) -> Target {
        Target::Domain(DomainName::new(name).unwrap(), port)
    }

    #[test]
    fn head_lengths() {
        assert_eq!(
            request_len(b"GET http://a/ HTTP/1.1\r\nA: b\r\n\r\nbody"),
            Ok(Some(32))
        );
        assert_eq!(request_len(b"GET http://a/ HTTP/1.1\r\nA: b\r\n"), Ok(None));
        assert_eq!(
            request_len(b"\x16\x03\x01\x02\x00"),
            Err(HeadError::BadRequest)
        );
        assert_eq!(request_len(&vec![b'a'; MAX_HEAD]), Err(HeadError::TooLarge));
        assert_eq!(response_len(b"HTTP/1.1 200 OK\r\n\r\nx"), Ok(Some(19)));
        assert_eq!(response_len(b"HTTP/1.1 200"), Ok(None));
        assert_eq!(response_len(b"SSH-2.0\r\n"), Err(()));
    }

    #[test]
    fn targets() {
        let cases = [
            (
                "CONNECT example.com:443 HTTP/1.1\r\n\r\n",
                domain("example.com", 443),
            ),
            (
                "CONNECT [2001:db8::1]:8443 HTTP/1.1\r\n\r\n",
                Target::Socket("[2001:db8::1]:8443".parse().unwrap()),
            ),
            (
                "GET http://Example.com/a?b HTTP/1.1\r\n\r\n",
                domain("example.com", 80),
            ),
            (
                "GET http://10.0.0.1:8080 HTTP/1.1\r\n\r\n",
                Target::Socket("10.0.0.1:8080".parse().unwrap()),
            ),
            // Underscores are valid in DNS names (RFC 2181) and URI hosts.
            (
                "CONNECT dev_box.example:22 HTTP/1.1\r\n\r\n",
                domain("dev_box.example", 22),
            ),
        ];
        for (head, target) in cases {
            assert_eq!(
                Request::parse(head.as_bytes()).unwrap().target,
                target,
                "{head}"
            );
        }
        for bad in [
            "CONNECT example.com HTTP/1.1\r\n\r\n",
            "CONNECT example.com:0 HTTP/1.1\r\n\r\n",
            "GET /relative HTTP/1.1\r\nHost: a\r\n\r\n",
            "GET https://example.com/ HTTP/1.1\r\n\r\n",
            "GET http://user@example.com/ HTTP/1.1\r\n\r\n",
            "GET http://[::1/ HTTP/1.1\r\n\r\n",
            "GET http://bad!host/ HTTP/1.1\r\n\r\n",
        ] {
            assert_eq!(
                Request::parse(bad.as_bytes()).err(),
                Some(HeadError::BadRequest),
                "{bad}"
            );
        }
    }

    #[test]
    fn rewrites_to_origin_form_without_hop_by_hop_fields() {
        let req = Request::parse(
            b"GET http://example.com:8080?q=1 HTTP/1.1\r\nHost: wrong\r\nProxy-Connection: keep-alive\r\n\
              Proxy-Authorization: Basic eDp5\r\nConnection: X-Trace\r\nX-Trace: 1\r\nKeep-Alive: 5\r\n\
              TE: trailers\r\nAccept: */*\r\n\r\n",
        )
        .unwrap();
        assert!(req.keep_alive());
        assert_eq!(
            String::from_utf8(req.encode_forward(false)).unwrap(),
            "GET /?q=1 HTTP/1.1\r\nHost: example.com:8080\r\nAccept: */*\r\n\r\n"
        );
        assert!(
            String::from_utf8(req.encode_forward(true))
                .unwrap()
                .ends_with("Connection: close\r\n\r\n")
        );
    }

    #[test]
    fn upgrade_keeps_its_fields() {
        let req = Request::parse(
            b"GET http://example.com/ws HTTP/1.1\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\r\n",
        )
        .unwrap();
        assert!(req.upgrade());
        assert_eq!(
            String::from_utf8(req.encode_forward(false)).unwrap(),
            "GET /ws HTTP/1.1\r\nHost: example.com\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n"
        );
    }

    #[test]
    fn request_framing() {
        let framing = |head: &str| Request::parse(head.as_bytes()).unwrap().framing();
        assert_eq!(
            framing("GET http://a/ HTTP/1.1\r\n\r\n"),
            Ok(Framing::EMPTY)
        );
        assert_eq!(
            framing("POST http://a/ HTTP/1.1\r\nContent-Length: 5, 5\r\n\r\n"),
            Ok(Framing::Length(5))
        );
        assert_eq!(
            framing("POST http://a/ HTTP/1.1\r\nTransfer-Encoding: gzip, chunked\r\n\r\n"),
            Ok(Framing::chunked())
        );
        for bad in [
            "POST http://a/ HTTP/1.1\r\nContent-Length: 5\r\nContent-Length: 6\r\n\r\n",
            "POST http://a/ HTTP/1.1\r\nContent-Length: -1\r\n\r\n",
            "POST http://a/ HTTP/1.1\r\nTransfer-Encoding: chunked\r\nContent-Length: 5\r\n\r\n",
            "POST http://a/ HTTP/1.1\r\nTransfer-Encoding: gzip\r\n\r\n",
        ] {
            assert_eq!(framing(bad), Err(HeadError::BadRequest), "{bad}");
        }
        assert!(
            !Request::parse(b"GET http://a/ HTTP/1.0\r\n\r\n")
                .unwrap()
                .keep_alive()
        );
        assert!(
            !Request::parse(b"GET http://a/ HTTP/1.1\r\nConnection: close\r\n\r\n")
                .unwrap()
                .keep_alive()
        );
    }

    #[test]
    fn response_framing_and_rewrite() {
        let Response::Final { head, framing, close } = Response::parse(
            b"HTTP/1.1 200 OK\r\nConnection: keep-alive, X-A\r\nKeep-Alive: timeout=5\r\nX-A: 1\r\nContent-Length: 3\r\n\r\n",
            false,
            false,
        )
        .unwrap() else {
            panic!("final")
        };
        assert_eq!(
            String::from_utf8(head).unwrap(),
            "HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\n"
        );
        assert_eq!((framing, close), (Some(Framing::Length(3)), false));

        let parse =
            |head: &str, head_request| match Response::parse(head.as_bytes(), head_request, false)
                .unwrap()
            {
                Response::Final { framing, close, .. } => (framing, close),
                other => panic!("{other:?}"),
            };
        assert_eq!(
            parse("HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\n", true),
            (Some(Framing::EMPTY), false)
        );
        assert_eq!(
            parse("HTTP/1.1 204 No Content\r\n\r\n", false),
            (Some(Framing::EMPTY), false)
        );
        assert_eq!(parse("HTTP/1.1 200 OK\r\n\r\n", false), (None, true));
        assert_eq!(
            parse("HTTP/1.0 200 OK\r\nContent-Length: 1\r\n\r\n", false),
            (Some(Framing::Length(1)), true)
        );
        assert_eq!(
            parse(
                "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nContent-Length: 9\r\n\r\n",
                false
            ),
            (Some(Framing::chunked()), false)
        );
        assert!(matches!(
            Response::parse(b"HTTP/1.1 100 Continue\r\n\r\n", false, false),
            Ok(Response::Interim(_))
        ));
        assert!(matches!(
            Response::parse(b"HTTP/1.1 101 Switching Protocols\r\n\r\n", false, false),
            Ok(Response::Switching(_))
        ));
        let Ok(Response::Final { head, .. }) =
            Response::parse(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n", false, true)
        else {
            panic!()
        };
        assert!(
            String::from_utf8(head)
                .unwrap()
                .ends_with("Connection: close\r\n\r\n")
        );
    }
}
