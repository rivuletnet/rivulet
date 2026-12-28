//! The HTTP/1.1 heads of the upgrade transports (WebSocket, HTTPUpgrade):
//! writing a request or response, reading one, and the header values both
//! transports derive from the settings.
use crate::{carrier::Server, lazy, settings::transport::Headers};
use rivulet_core::{
    buf::{AllocHint, Buf, BufPool},
    stream::{Duplex, RecvStream, SendStream},
};
use std::{
    future::poll_fn,
    io,
    net::IpAddr,
    pin::Pin,
    task::{Context, Poll},
};

/// The longest head read.
pub(crate) const MAX_HEAD: usize = 16 << 10;
/// Headers a head may have.
const MAX_HEADERS: usize = 64;

/// Header lines in order.
#[derive(Debug, Default, Clone)]
pub(crate) struct Lines(pub(crate) Vec<(String, String)>);

impl Lines {
    pub(crate) fn push(&mut self, name: &str, value: &str) {
        self.0.push((name.to_owned(), value.to_owned()));
    }

    /// Replaces the value of `name` (case-insensitive) where it is, or
    /// appends it.
    pub(crate) fn set(&mut self, name: &str, value: &str) {
        match self
            .0
            .iter_mut()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
        {
            Some(line) => line.1 = value.to_owned(),
            None => self.push(name, value),
        }
    }

    /// Applies configured headers: one already present takes the
    /// configured values in its place, the others are added at the end.
    /// Names in `skip` are left to the caller.
    pub(crate) fn merge(&mut self, headers: &Headers, skip: &[&str]) {
        for (name, values) in headers {
            if skip.iter().any(|s| s.eq_ignore_ascii_case(name)) {
                continue;
            }
            match self
                .0
                .iter()
                .position(|(n, _)| n.eq_ignore_ascii_case(name))
            {
                Some(at) => {
                    self.0.remove(at);
                    for (i, v) in values.iter().enumerate() {
                        self.0.insert(at + i, (name.clone(), v.clone()));
                    }
                }
                None => {
                    for v in values {
                        self.push(name, v);
                    }
                }
            }
        }
    }

    /// The request head `GET target HTTP/1.1` with these lines.
    pub(crate) fn request(&self, target: &str) -> Vec<u8> {
        let mut out = format!("GET {target} HTTP/1.1\r\n").into_bytes();
        self.write(&mut out);
        out
    }

    /// The response head with `status` and these lines.
    pub(crate) fn response(&self, status: &str) -> Vec<u8> {
        let mut out = format!("HTTP/1.1 {status}\r\n").into_bytes();
        self.write(&mut out);
        out
    }

    fn write(&self, out: &mut Vec<u8>) {
        for (name, value) in &self.0 {
            out.extend_from_slice(name.as_bytes());
            out.extend_from_slice(b": ");
            out.extend_from_slice(value.as_bytes());
            out.extend_from_slice(b"\r\n");
        }
        out.extend_from_slice(b"\r\n");
    }
}

/// Whether a comma-separated header value lists `token` (case-insensitive).
pub(crate) fn lists(value: Option<&str>, token: &str) -> bool {
    value.is_some_and(|v| v.split(',').any(|t| t.trim().eq_ignore_ascii_case(token)))
}

/// A parsed response head.
#[derive(Debug)]
pub(crate) struct Response {
    pub(crate) status: u16,
    pub(crate) headers: Vec<(String, String)>,
}

impl Response {
    pub(crate) fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

/// Parses a response head from the start of `input`: the response and its
/// length, or `None` when incomplete.
pub(crate) fn parse_response(input: &[u8]) -> io::Result<Option<(Response, usize)>> {
    let mut headers = [httparse::EMPTY_HEADER; MAX_HEADERS];
    let mut response = httparse::Response::new(&mut headers);
    match response.parse(input) {
        Ok(httparse::Status::Complete(n)) => Ok(Some((
            Response {
                status: response.code.unwrap_or(0),
                headers: response
                    .headers
                    .iter()
                    .map(|h| {
                        (
                            h.name.to_owned(),
                            String::from_utf8_lossy(h.value).into_owned(),
                        )
                    })
                    .collect(),
            },
            n,
        ))),
        Ok(httparse::Status::Partial) if input.len() > MAX_HEAD => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "the response head is too long",
        )),
        Ok(httparse::Status::Partial) => Ok(None),
        Err(e) => Err(io::Error::new(io::ErrorKind::InvalidData, e)),
    }
}

/// Reads a head (up to the empty line) from `recv`, returning it and the
/// bytes read past it.
pub(crate) async fn read_head(
    recv: &mut Pin<Box<dyn RecvStream>>,
) -> io::Result<(Vec<u8>, Option<Buf>)> {
    let mut head = Vec::new();
    loop {
        let Some(chunk) = poll_fn(|cx| recv.as_mut().poll_recv(cx)).await? else {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "the peer closed before the end of the HTTP head",
            ));
        };
        let start = head.len().saturating_sub(3);
        head.extend_from_slice(chunk.as_slice());
        if let Some(at) = head[start..].windows(4).position(|w| w == b"\r\n\r\n") {
            let end = start + at + 4;
            let extra = head.len() - end;
            head.truncate(end);
            let leftover = (extra > 0).then(|| {
                let mut chunk = chunk;
                let len = chunk.as_slice().len();
                chunk.advance(len - extra);
                chunk
            });
            return Ok((head, leftover));
        }
        if head.len() > MAX_HEAD {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "the HTTP head is too long",
            ));
        }
    }
}

/// Sends `bytes` as one chunk and flushes.
pub(crate) async fn send(
    send: &mut Pin<Box<dyn SendStream>>,
    bytes: &[u8],
    pool: &BufPool,
) -> io::Result<()> {
    poll_fn(|cx| send.as_mut().poll_ready(cx)).await?;
    let mut buf = pool.allocate(send.headroom(), bytes.len(), send.tailroom());
    buf.append(bytes);
    send.as_mut().start_send(buf)?;
    poll_fn(|cx| send.as_mut().poll_flush(cx)).await
}

/// Writes `request` and reads the response head: the response and the
/// bytes read past it. A malformed response is a rejection
/// ([`lazy::is_rejection`]).
pub(crate) async fn exchange(
    stream: &mut Duplex,
    request: &[u8],
    pool: &BufPool,
) -> io::Result<(Response, Option<Buf>)> {
    send(&mut stream.send, request, pool).await?;
    let (head, leftover) = read_head(&mut stream.recv).await?;
    let (response, _) = parse_response(&head)
        .map_err(lazy::rejection)?
        .ok_or_else(|| lazy::rejection(io::Error::new(io::ErrorKind::InvalidData, "bad head")))?;
    Ok((response, leftover))
}

/// The `Host` value: a configured one as it is, otherwise `name` (the TLS
/// server name or the server) with the port unless it is the scheme's
/// default.
pub(crate) fn host(configured: Option<&str>, name: &str, port: u16, secure: bool) -> String {
    if let Some(host) = configured.filter(|h| !h.is_empty()) {
        return host.to_owned();
    }
    let name = match name.parse::<IpAddr>() {
        Ok(IpAddr::V6(_)) => format!("[{name}]"),
        _ => name.to_owned(),
    };
    let default = if secure { 443 } else { 80 };
    if port == default {
        name
    } else {
        format!("{name}:{port}")
    }
}

/// Whether Chromium treats the host (a `Host` value) as local
/// (`net::IsLocalhost`): it then advertises `br` and `zstd` even without
/// TLS.
pub(crate) fn is_localhost(host: &str) -> bool {
    let host = if let Some(rest) = host.strip_prefix('[') {
        rest.split(']').next().unwrap_or(rest)
    } else if host.matches(':').count() == 1 {
        host.split(':').next().unwrap_or(host)
    } else {
        host
    };
    let lower = host.to_ascii_lowercase();
    if lower == "localhost" || lower.ends_with(".localhost") {
        return true;
    }
    host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

/// Chrome's WebSocket handshake headers up to `Accept-Language`, in its
/// order (see [`crate::ws`]): `version` adds `Sec-WebSocket-Version`.
pub(crate) fn chrome_upgrade(host: &str, secure: bool, version: bool) -> Lines {
    let scheme = if secure { "https" } else { "http" };
    // net/http/http_request_headers.cc, SetAcceptEncodingIfMissing.
    let encoding = if secure || is_localhost(host) {
        "gzip, deflate, br, zstd"
    } else {
        "gzip, deflate"
    };
    let mut lines = Lines::default();
    lines.push("Host", host);
    lines.push("Connection", "Upgrade");
    lines.push("Pragma", "no-cache");
    lines.push("Cache-Control", "no-cache");
    lines.push(
        "User-Agent",
        rivulet_tls::ChromeProfile::v154().user_agent(),
    );
    lines.push("Upgrade", "websocket");
    lines.push("Origin", &format!("{scheme}://{host}"));
    if version {
        lines.push("Sec-WebSocket-Version", "13");
    }
    lines.push("Accept-Encoding", encoding);
    // Chrome's default for en-US, as Naive's.
    lines.push("Accept-Language", "en-US,en;q=0.9");
    lines
}

/// The name a server's `Host` falls back to: the TLS server name, else
/// the server.
pub(crate) fn default_name(tls_name: Option<&str>, server: &Server) -> String {
    tls_name.map_or_else(|| server.host_text(), str::to_owned)
}

/// A receive half with bytes already read in front.
struct Prepended {
    first: Option<Buf>,
    inner: Pin<Box<dyn RecvStream>>,
}

impl RecvStream for Prepended {
    fn poll_recv(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<Option<Buf>>> {
        if let Some(buf) = self.first.take() {
            return Poll::Ready(Ok(Some(buf)));
        }
        self.inner.as_mut().poll_recv(cx)
    }
    fn set_alloc_hint(mut self: Pin<&mut Self>, hint: AllocHint) {
        self.inner.as_mut().set_alloc_hint(hint);
    }
}

/// `inner` with `first` returned before it, if any.
pub(crate) fn prepended(
    first: Option<Buf>,
    inner: Pin<Box<dyn RecvStream>>,
) -> Pin<Box<dyn RecvStream>> {
    match first {
        Some(first) if !first.as_slice().is_empty() => Box::pin(Prepended {
            first: Some(first),
            inner,
        }),
        _ => inner,
    }
}

/// A parsed request head.
#[derive(Debug)]
pub(crate) struct Request {
    pub(crate) method: String,
    pub(crate) target: String,
    pub(crate) headers: Vec<(String, String)>,
}

impl Request {
    pub(crate) fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

/// Parses a complete request head.
pub(crate) fn parse_request(head: &[u8]) -> io::Result<Request> {
    let mut headers = [httparse::EMPTY_HEADER; MAX_HEADERS];
    let mut request = httparse::Request::new(&mut headers);
    match request.parse(head) {
        Ok(httparse::Status::Complete(_)) => Ok(Request {
            method: request.method.unwrap_or_default().to_owned(),
            target: request.path.unwrap_or_default().to_owned(),
            headers: request
                .headers
                .iter()
                .map(|h| {
                    (
                        h.name.to_owned(),
                        String::from_utf8_lossy(h.value).into_owned(),
                    )
                })
                .collect(),
        }),
        Ok(httparse::Status::Partial) => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "incomplete request head",
        )),
        Err(e) => Err(io::Error::new(io::ErrorKind::InvalidData, e)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts() {
        assert_eq!(host(None, "example.com", 443, true), "example.com");
        assert_eq!(host(None, "example.com", 443, false), "example.com:443");
        assert_eq!(host(None, "::1", 8080, false), "[::1]:8080");
        assert_eq!(
            host(Some("cdn.example"), "1.2.3.4", 80, false),
            "cdn.example"
        );
        for local in [
            "localhost",
            "a.localhost:80",
            "127.0.0.1:8080",
            "[::1]:1",
            "::1",
        ] {
            assert!(is_localhost(local), "{local}");
        }
        assert!(!is_localhost("example.com:80"));
    }

    #[test]
    fn merging_keeps_positions() {
        let mut lines = Lines::default();
        lines.push("Host", "a");
        lines.push("User-Agent", "chrome");
        lines.push("Accept", "x");
        let mut headers = Headers::new();
        headers.insert("user-agent".into(), vec!["mine".into()]);
        headers.insert("X-Extra".into(), vec!["1".into(), "2".into()]);
        headers.insert("Host".into(), vec!["skip".into()]);
        lines.merge(&headers, &["host"]);
        let names: Vec<_> = lines.0.iter().map(|(n, v)| format!("{n}={v}")).collect();
        assert_eq!(
            names,
            [
                "Host=a",
                "user-agent=mine",
                "Accept=x",
                "X-Extra=1",
                "X-Extra=2"
            ]
        );
        assert_eq!(lines.request("/p"), b"GET /p HTTP/1.1\r\nHost: a\r\nuser-agent: mine\r\nAccept: x\r\nX-Extra: 1\r\nX-Extra: 2\r\n\r\n");
    }

    #[test]
    fn responses() {
        let head = b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade, keep-alive\r\n\r\nrest";
        let (r, n) = parse_response(head).unwrap().unwrap();
        assert_eq!((r.status, &head[n..]), (101, &b"rest"[..]));
        assert!(lists(r.header("connection"), "upgrade"));
        assert!(parse_response(b"HTTP/1.1 101 OK\r\nUp").unwrap().is_none());
        assert!(parse_response(b"garbage\r\n\r\n").is_err());
    }
}
