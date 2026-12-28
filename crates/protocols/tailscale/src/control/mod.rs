//! The control client: the server's key, the ts2021 upgrade and Noise
//! handshake, and HTTP/2 requests for registration and the network map.
mod http1;
mod noise_stream;

use crate::{
    Error,
    dial::{Connector, Endpoint},
    key::{MachinePublic, PrivateKey},
    noise::{self, Initiator},
    tailcfg::{
        CAPABILITY_VERSION, MapRequest, MapResponse, RegisterRequest, RegisterResponse, ServerKeys,
    },
};
use base64ct::{Base64, Encoding};
use bytes::{Bytes, BytesMut};
use noise_stream::{FRAME_HEADER_LEN, NoiseStream, TYPE_ERROR, TYPE_RESPONSE};
use std::{fmt, io::Read, str::FromStr};
use tokio::{io::AsyncReadExt, task::JoinHandle};

const UPGRADE: &str = "tailscale-control-protocol";
const HANDSHAKE_HEADER: &str = "X-Tailscale-Handshake";
const PROLOGUE_PREFIX: &str = "Tailscale Control Protocol v";
/// Largest compressed map message accepted, as in Go's client.
const MAX_COMPRESSED_MESSAGE: usize = 256 << 20;
/// Largest decompressed map message accepted, as in Go's client.
const MAX_DECODED_MESSAGE: u64 = 1 << 30;
const MAX_RESPONSE_BODY: usize = 4 << 20;

/// The control server's URL: `https://host[:port]` (or `http://` for test
/// setups), without a path.
#[derive(Clone, PartialEq, Eq)]
pub struct ControlUrl(Endpoint);

impl fmt::Debug for ControlUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ControlUrl({self})")
    }
}

impl fmt::Display for ControlUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let scheme = if self.0.tls { "https" } else { "http" };
        write!(f, "{scheme}://{}", self.0.authority())
    }
}

impl ControlUrl {
    /// The host: a name or an address literal (without brackets).
    pub fn host(&self) -> &str {
        &self.0.host
    }
    /// The control server's TCP destination.
    pub fn target(&self) -> Option<rivulet_core::addr::Target> {
        self.0.target().ok()
    }
}

impl FromStr for ControlUrl {
    type Err = Error;
    fn from_str(text: &str) -> Result<Self, Error> {
        let bad = |why: &str| Error::Config(format!("control URL {text:?}: {why}"));
        let (tls, rest) = if let Some(rest) = text.strip_prefix("https://") {
            (true, rest)
        } else if let Some(rest) = text.strip_prefix("http://") {
            (false, rest)
        } else {
            return Err(bad("expected https:// or http://"));
        };
        let authority = rest.strip_suffix('/').unwrap_or(rest);
        if authority.is_empty() || authority.contains(['/', '?', '#', '@']) {
            return Err(bad("expected only a host and an optional port"));
        }
        let (host, port) = if let Some(v6) = authority.strip_prefix('[') {
            let (host, after) = v6.split_once(']').ok_or_else(|| bad("unclosed ["))?;
            (host.to_owned(), after.strip_prefix(':'))
        } else {
            match authority.rsplit_once(':') {
                Some((host, port)) => (host.to_owned(), Some(port)),
                None => (authority.to_owned(), None),
            }
        };
        let port = match port {
            Some(port) => port.parse().map_err(|_| bad("invalid port"))?,
            None if tls => 443,
            None => 80,
        };
        if host.is_empty() {
            return Err(bad("empty host"));
        }
        Ok(Self(Endpoint {
            host: host.to_ascii_lowercase(),
            port,
            tls,
        }))
    }
}

/// An open ts2021 session with the control server.
pub struct ControlClient {
    url: ControlUrl,
    requests: h2::client::SendRequest<Bytes>,
    driver: JoinHandle<()>,
}

impl fmt::Debug for ControlClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ControlClient")
            .field("url", &self.url)
            .finish_non_exhaustive()
    }
}

impl Drop for ControlClient {
    fn drop(&mut self) {
        self.driver.abort();
    }
}

fn status_error(what: &str, status: u16, body: &[u8]) -> Error {
    Error::Status {
        what: what.to_owned(),
        status,
        message: String::from_utf8_lossy(&body[..body.len().min(200)])
            .trim()
            .to_owned(),
        retry_after: None,
    }
}

/// How long to wait before the next attempt when an answer says the
/// server is rate limiting (Go's `isRateLimitedResponse` and
/// `parseRateLimitError`, capability version 147): HTTP 429, or 503 with a
/// `Retry-After`. The header is seconds or an HTTP date; without a usable
/// one (or one beyond an hour) the wait is 5 to 10 seconds. `None` for other
/// answers, which take the usual backoff.
pub(crate) fn rate_limit_wait(
    status: u16,
    header: Option<&str>,
    now: std::time::SystemTime,
) -> Option<std::time::Duration> {
    use std::time::Duration;
    if status != 429 && !(status == 503 && header.is_some()) {
        return None;
    }
    let asked = header.and_then(|v| {
        let v = v.trim();
        match v.parse::<u64>() {
            Ok(secs) => Some(Duration::from_secs(secs)),
            Err(_) => http_date(v)?.duration_since(now).ok(),
        }
    });
    Some(match asked {
        Some(wait) if !wait.is_zero() && wait <= Duration::from_secs(3600) => wait,
        _ => Duration::from_millis(5000 + rivulet_tls::crypto::random_u64() % 5000),
    })
}

/// An HTTP date in the IMF-fixdate form (`Sun, 06 Nov 1994 08:49:37 GMT`).
fn http_date(text: &str) -> Option<std::time::SystemTime> {
    let mut parts = text.split_whitespace();
    let _weekday = parts.next()?;
    let day: u32 = parts.next()?.parse().ok()?;
    let name = parts.next()?;
    let month = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ]
    .iter()
    .position(|m| *m == name)? as u32
        + 1;
    let year: i64 = parts.next()?.parse().ok()?;
    let mut clock = parts.next()?.split(':').map(|n| n.parse::<u64>().ok());
    let (h, m, sec) = (clock.next()??, clock.next()??, clock.next()??);
    if parts.next()? != "GMT"
        || !(1970..10_000).contains(&year)
        || !(1..=31).contains(&day)
        || h > 23
        || m > 59
        || sec > 60
    {
        return None;
    }
    // Days since 1970-01-01 of a civil date (Howard Hinnant's algorithm).
    let (y, mo) = if month <= 2 {
        (year - 1, month + 9)
    } else {
        (year, month - 3)
    };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * i64::from(mo) + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let secs = u64::try_from(days).ok()? * 86_400 + h * 3600 + m * 60 + sec;
    Some(std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs))
}

// A stalled proxy must release the key fetch or Noise upgrade for its direct retry.
async fn handshake<T>(operation: impl Future<Output = Result<T, Error>>) -> Result<T, Error> {
    tokio::time::timeout(std::time::Duration::from_secs(15), operation)
        .await
        .map_err(|_| std::io::Error::from(std::io::ErrorKind::TimedOut))?
}

/// Fetches the server's Noise public key (`GET /key`).
pub(crate) async fn fetch_server_key(
    connector: &Connector,
    url: &ControlUrl,
) -> Result<MachinePublic, Error> {
    match handshake(fetch_key_once(connector, url)).await {
        Err(e) if let Some(direct) = connector.retry_after(&e) => {
            handshake(fetch_key_once(&direct, url)).await
        }
        result => result,
    }
}
async fn fetch_key_once(connector: &Connector, url: &ControlUrl) -> Result<MachinePublic, Error> {
    let mut io = connector.connect(&url.0, None, None).await?;
    let path = format!("/key?v={CAPABILITY_VERSION}");
    http1::send_request(
        &mut io,
        "GET",
        &url.0.authority(),
        &path,
        &[("Connection", "close")],
    )
    .await?;
    let head = http1::read_head(&mut io).await?;
    let body = http1::read_body(&mut io, &head).await?;
    if head.status != 200 {
        return Err(status_error("fetching the server key", head.status, &body));
    }
    let keys: ServerKeys = decode("/key", &body)?;
    if keys.public_key.is_zero() {
        return Err(Error::Control("server has no ts2021 key".into()));
    }
    Ok(keys.public_key)
}

impl ControlClient {
    /// Opens a session: upgrades a new connection to ts2021, runs the Noise
    /// IK handshake with the machine key and starts HTTP/2 inside it.
    pub(crate) async fn connect(
        connector: &Connector,
        url: &ControlUrl,
        server_key: &MachinePublic,
        machine: &PrivateKey,
    ) -> Result<Self, Error> {
        match handshake(Self::connect_once(connector, url, server_key, machine)).await {
            Err(e) if let Some(direct) = connector.retry_after(&e) => {
                handshake(Self::connect_once(&direct, url, server_key, machine)).await
            }
            result => result,
        }
    }
    async fn connect_once(
        connector: &Connector,
        url: &ControlUrl,
        server_key: &MachinePublic,
        machine: &PrivateKey,
    ) -> Result<Self, Error> {
        let prologue = format!("{PROLOGUE_PREFIX}{CAPABILITY_VERSION}");
        let mut initiation = Vec::with_capacity(5 + noise::INITIATION_LEN);
        initiation.extend_from_slice(&CAPABILITY_VERSION.to_be_bytes());
        initiation.push(1);
        initiation.extend_from_slice(&(noise::INITIATION_LEN as u16).to_be_bytes());
        let handshake = Initiator::start(
            noise::IK,
            prologue.as_bytes(),
            machine,
            &server_key.0,
            PrivateKey::generate(),
            &[],
            &mut initiation,
        )
        .map_err(|e| Error::Control(format!("Noise handshake: {e}")))?;

        let mut io = connector.connect(&url.0, None, None).await?;
        let encoded = Base64::encode_string(&initiation);
        http1::send_request(
            &mut io,
            "POST",
            &url.0.authority(),
            "/ts2021",
            &[
                ("Upgrade", UPGRADE),
                ("Connection", "upgrade"),
                (HANDSHAKE_HEADER, &encoded),
                ("Content-Length", "0"),
            ],
        )
        .await?;
        let head = http1::read_head(&mut io).await?;
        if head.status != 101 {
            let body = head.rest.clone();
            return Err(status_error("ts2021 upgrade", head.status, &body));
        }
        if !head
            .header("upgrade")
            .is_some_and(|v| v.eq_ignore_ascii_case(UPGRADE))
        {
            return Err(Error::Control(
                "server switched to an unexpected protocol".into(),
            ));
        }

        // The Noise response: a 3-byte header and the 48-byte message.
        let mut buffered = head.rest;
        while buffered.len() < FRAME_HEADER_LEN {
            read_more(&mut io, &mut buffered).await?;
        }
        let len = usize::from(u16::from_be_bytes([buffered[1], buffered[2]]));
        while buffered.len() < FRAME_HEADER_LEN + len {
            read_more(&mut io, &mut buffered).await?;
        }
        let body = &buffered[FRAME_HEADER_LEN..FRAME_HEADER_LEN + len];
        match buffered[0] {
            TYPE_RESPONSE if len == noise::RESPONSE_LEN => {}
            TYPE_ERROR => {
                return Err(Error::Control(format!(
                    "handshake refused: {}",
                    String::from_utf8_lossy(body)
                )));
            }
            other => {
                return Err(Error::Control(format!(
                    "unexpected handshake frame type {other} of {len} bytes"
                )));
            }
        }
        let (keys, _) = handshake
            .finish(body, None)
            .map_err(|e| Error::Control(format!("Noise handshake: {e}")))?;
        let leftover = buffered[FRAME_HEADER_LEN + len..].to_vec();
        let stream = NoiseStream::new(io, &keys.send, &keys.recv, leftover);

        let (requests, connection) = h2::client::Builder::new()
            .handshake::<_, Bytes>(stream)
            .await?;
        let driver = tokio::spawn(async move {
            if let Err(error) = connection.await {
                tracing::debug!(%error, "control connection ended");
            }
        });
        let requests = requests.ready().await?;
        Ok(Self {
            url: url.clone(),
            requests,
            driver,
        })
    }

    /// Whether the HTTP/2 connection has ended.
    pub(crate) fn is_closed(&self) -> bool {
        self.driver.is_finished()
    }

    async fn post(&self, path: &str, body: Vec<u8>) -> Result<h2::RecvStream, Error> {
        let request = http::Request::post(format!("https://{}{path}", self.url.0.authority()))
            .header("content-type", "application/json")
            .body(())
            .map_err(|e| Error::Control(format!("building request: {e}")))?;
        let mut requests = self.requests.clone().ready().await?;
        let (response, mut send) = requests.send_request(request, false)?;
        send.send_data(Bytes::from(body), true)?;
        let response = response.await?;
        let status = response.status().as_u16();
        let wait = rate_limit_wait(
            status,
            response
                .headers()
                .get(http::header::RETRY_AFTER)
                .and_then(|v| v.to_str().ok()),
            std::time::SystemTime::now(),
        );
        let mut body = response.into_body();
        if status != 200 {
            let bytes = read_body(&mut body, 4096).await.unwrap_or_default();
            let mut error = status_error(path, status, &bytes);
            if let Error::Status { retry_after, .. } = &mut error {
                *retry_after = wait;
            }
            return Err(error);
        }
        Ok(body)
    }

    /// A handle for requests of its own over this session.
    pub(crate) fn requester(&self) -> Requester {
        Requester {
            url: self.url.clone(),
            requests: self.requests.clone(),
        }
    }

    /// `POST /machine/register`.
    pub(crate) async fn register(
        &self,
        request: &RegisterRequest,
    ) -> Result<RegisterResponse, Error> {
        let mut body = self
            .post("/machine/register", serde_json::to_vec(request)?)
            .await?;
        let bytes = read_body(&mut body, MAX_RESPONSE_BODY).await?;
        decode("/machine/register", &bytes)
    }

    /// `POST /machine/map` with `Stream`: the message stream.
    pub(crate) async fn map(&self, request: &MapRequest) -> Result<MapStream, Error> {
        let body = self
            .post("/machine/map", serde_json::to_vec(request)?)
            .await?;
        Ok(MapStream {
            body,
            buffer: BytesMut::new(),
        })
    }

    /// `POST /machine/map` without `Stream`, which updates the server's
    /// view of this node. The answer is read and discarded unparsed, as Go's
    /// client does.
    pub(crate) async fn update(&self, request: &MapRequest) -> Result<(), Error> {
        let mut body = self
            .post("/machine/map", serde_json::to_vec(request)?)
            .await?;
        while let Some(chunk) = body.data().await {
            let chunk = chunk?;
            let _ = body.flow_control().release_capacity(chunk.len());
        }
        Ok(())
    }
}

/// Sends requests over an open session; cloned freely.
#[derive(Clone)]
pub(crate) struct Requester {
    url: ControlUrl,
    requests: h2::client::SendRequest<Bytes>,
}

impl Requester {
    /// Sends `method` to `path` with an optional JSON body; returns the
    /// status after reading the answer.
    async fn send(&self, method: &str, path: &str, body: Option<Vec<u8>>) -> Result<u16, Error> {
        let request = http::Request::builder()
            .method(method)
            .uri(format!("https://{}{path}", self.url.0.authority()))
            .header("content-type", "application/json")
            .body(())
            .map_err(|e| Error::Control(format!("building request: {e}")))?;
        let mut requests = self.requests.clone().ready().await?;
        let (response, mut send) = requests.send_request(request, body.is_none())?;
        if let Some(body) = body {
            send.send_data(Bytes::from(body), true)?;
        }
        let response = response.await?;
        let status = response.status().as_u16();
        let _ = read_body(&mut response.into_body(), 4096).await;
        Ok(status)
    }
}

/// A URL the control server gave: its endpoint and path.
fn split_url(url: &str) -> Result<(Endpoint, String), Error> {
    let bad = || Error::Control(format!("unusable URL {url:?}"));
    let (base, path) = match url.find("://").map(|at| at + 3) {
        Some(start) => match url[start..].find('/') {
            Some(at) => (&url[..start + at], &url[start + at..]),
            None => (url, "/"),
        },
        None => return Err(bad()),
    };
    let endpoint = base.parse::<ControlUrl>().map_err(|_| bad())?.0;
    Ok((endpoint, path.to_owned()))
}

/// Sends `method` to a URL of the control server: over the Noise session
/// when `noise` (the URL's path only), else over a connection of its own.
async fn request_url(
    connector: &Connector,
    requester: &Requester,
    url: &str,
    noise: bool,
    method: &str,
    body: Option<Vec<u8>>,
) -> Result<(), Error> {
    let (endpoint, path) = split_url(url)?;
    let status = if noise {
        requester.send(method, &path, body).await?
    } else {
        let mut io = connector.connect(&endpoint, None, None).await?;
        let length = body.as_ref().map_or(0, Vec::len).to_string();
        let mut headers = vec![("Content-Length", length.as_str()), ("Connection", "close")];
        if body.is_some() {
            headers.push(("Content-Type", "application/json"));
        }
        http1::send_request(&mut io, method, &endpoint.authority(), &path, &headers).await?;
        if let Some(body) = &body {
            use tokio::io::AsyncWriteExt;
            io.write_all(body).await?;
            io.flush().await?;
        }
        http1::read_head(&mut io).await?.status
    };
    if (200..300).contains(&status) {
        Ok(())
    } else {
        Err(status_error(url, status, &[]))
    }
}

/// `HEAD` of a URL the server gave in a `PingRequest`.
pub(crate) async fn head(
    connector: &Connector,
    requester: &Requester,
    url: &str,
    noise: bool,
) -> Result<(), Error> {
    request_url(connector, requester, url, noise, "HEAD", None).await
}

/// `POST` of raw bytes to a URL the server gave (a c2n answer).
pub(crate) async fn post_bytes(
    connector: &Connector,
    requester: &Requester,
    url: &str,
    noise: bool,
    body: Vec<u8>,
) -> Result<(), Error> {
    request_url(connector, requester, url, noise, "POST", Some(body)).await
}

/// `POST` of a JSON body to a URL the server gave.
pub(crate) async fn post_json(
    connector: &Connector,
    requester: &Requester,
    url: &str,
    noise: bool,
    body: &serde_json::Value,
) -> Result<(), Error> {
    request_url(
        connector,
        requester,
        url,
        noise,
        "POST",
        Some(serde_json::to_vec(body)?),
    )
    .await
}

/// Decodes the JSON answer to `what`; a failure names the field it is in.
pub(crate) fn decode<'a, T: serde::Deserialize<'a>>(
    what: &str,
    json: &'a [u8],
) -> Result<T, Error> {
    let fail = |path: String, source| Error::Decode {
        what: what.to_owned(),
        path,
        source,
    };
    let mut deserializer = serde_json::Deserializer::from_slice(json);
    let value = serde_path_to_error::deserialize(&mut deserializer).map_err(|e| {
        let path = e.path().to_string();
        let path = if path == "." {
            "the response".to_owned()
        } else {
            path
        };
        fail(path, e.into_inner())
    })?;
    deserializer
        .end()
        .map_err(|e| fail("the response".to_owned(), e))?;
    Ok(value)
}

/// Reads an HTTP/1.1 response head, for other upgrades (DERP).
pub(crate) async fn read_http_head<S: tokio::io::AsyncRead + Unpin>(
    io: &mut S,
) -> Result<HttpHead, Error> {
    let head = http1::read_head(io).await?;
    Ok(HttpHead {
        status: head.status,
        rest: head.rest,
    })
}

/// The parts of an HTTP/1.1 response head other modules need.
#[derive(Debug)]
pub(crate) struct HttpHead {
    pub(crate) status: u16,
    pub(crate) rest: Vec<u8>,
}

async fn read_more<S: tokio::io::AsyncRead + Unpin>(
    io: &mut S,
    buffer: &mut Vec<u8>,
) -> Result<(), Error> {
    let mut chunk = [0u8; 512];
    let n = io.read(&mut chunk).await?;
    if n == 0 {
        return Err(Error::Io(std::io::ErrorKind::UnexpectedEof.into()));
    }
    buffer.extend_from_slice(&chunk[..n]);
    Ok(())
}

async fn read_body(body: &mut h2::RecvStream, limit: usize) -> Result<Vec<u8>, Error> {
    let mut out = Vec::new();
    while let Some(chunk) = body.data().await {
        let chunk = chunk?;
        let _ = body.flow_control().release_capacity(chunk.len());
        out.extend_from_slice(&chunk);
        if out.len() > limit {
            return Err(Error::Control("response body too long".into()));
        }
    }
    Ok(out)
}

/// The messages of a map session: a little-endian length, then a zstd
/// frame holding the JSON of one [`MapResponse`].
pub struct MapStream {
    body: h2::RecvStream,
    buffer: BytesMut,
}

impl fmt::Debug for MapStream {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MapStream").finish_non_exhaustive()
    }
}

impl MapStream {
    async fn fill(&mut self, want: usize) -> Result<bool, Error> {
        while self.buffer.len() < want {
            match self.body.data().await {
                Some(chunk) => {
                    let chunk = chunk?;
                    let _ = self.body.flow_control().release_capacity(chunk.len());
                    self.buffer.extend_from_slice(&chunk);
                }
                None => return Ok(false),
            }
        }
        Ok(true)
    }

    /// The next message, or `None` when the server ended the session.
    pub async fn next(&mut self) -> Result<Option<MapResponse>, Error> {
        if !self.fill(4).await? {
            if self.buffer.is_empty() {
                return Ok(None);
            }
            return Err(Error::Control("map session ended mid-message".into()));
        }
        let len = u32::from_le_bytes(self.buffer[..4].try_into().expect("4 bytes")) as usize;
        if len > MAX_COMPRESSED_MESSAGE {
            return Err(Error::Control(format!("map message of {len} bytes")));
        }
        if !self.fill(4 + len).await? {
            return Err(Error::Control("map session ended mid-message".into()));
        }
        let message = self.buffer.split_to(4 + len);
        let json = decompress(&message[4..])?;
        decode("/machine/map", &json).map(Some)
    }
}

/// Decodes the zstd frames of one message.
pub(crate) fn decompress(mut data: &[u8]) -> Result<Vec<u8>, Error> {
    let mut out = Vec::new();
    while !data.is_empty() {
        let mut decoder = ruzstd::decoding::StreamingDecoder::new(&mut data)
            .map_err(|e| Error::Control(format!("zstd: {e}")))?;
        let limit = MAX_DECODED_MESSAGE + 1 - out.len() as u64;
        (&mut decoder)
            .take(limit)
            .read_to_end(&mut out)
            .map_err(|e| Error::Control(format!("zstd: {e}")))?;
        if out.len() as u64 > MAX_DECODED_MESSAGE {
            return Err(Error::Control("map message too large".into()));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ping_urls_and_retry_after() {
        let (endpoint, path) = split_url("https://hs.example:8443/machine/ping?x=1").unwrap();
        assert_eq!(
            (endpoint.host.as_str(), endpoint.port, endpoint.tls),
            ("hs.example", 8443, true)
        );
        assert_eq!(path, "/machine/ping?x=1");
        let (endpoint, path) = split_url("http://10.0.0.1").unwrap();
        assert_eq!(
            (endpoint.port, endpoint.tls, path.as_str()),
            (80, false, "/")
        );
        assert!(split_url("hs.example/ping").is_err());
        use std::time::{Duration, UNIX_EPOCH};
        let now = UNIX_EPOCH + Duration::from_secs(1_792_222_000);
        assert_eq!(
            rate_limit_wait(429, Some(" 30 "), now),
            Some(Duration::from_secs(30))
        );
        // 2026-10-21 07:28:00 UTC is 1_792_567_680.
        assert_eq!(
            http_date("Wed, 21 Oct 2026 07:28:00 GMT"),
            Some(UNIX_EPOCH + Duration::from_secs(1_792_567_680))
        );
        let soon = UNIX_EPOCH + Duration::from_secs(1_792_567_680 - 90);
        assert_eq!(
            rate_limit_wait(503, Some("Wed, 21 Oct 2026 07:28:00 GMT"), soon),
            Some(Duration::from_secs(90))
        );
        assert_eq!(
            http_date("Sun, 06 Nov 1994 08:49:37 GMT"),
            Some(UNIX_EPOCH + Duration::from_secs(784_111_777))
        );
        // 503 without the header is an ordinary failure; other codes too.
        assert_eq!(rate_limit_wait(503, None, now), None);
        assert_eq!(rate_limit_wait(500, Some("5"), now), None);
        // Missing, zero, past, unreadable or over an hour: 5 to 10 seconds.
        for header in [
            None,
            Some("0"),
            Some("7200"),
            Some("soon"),
            Some("Mon, 01 Jan 2001 00:00:00 GMT"),
        ] {
            let wait = rate_limit_wait(429, header, now).unwrap();
            assert!(
                (Duration::from_secs(5)..Duration::from_secs(10)).contains(&wait),
                "{header:?}"
            );
        }
        for year in ["300000000000", "9223372036854775807", "-1", "10000"] {
            let date = format!("Sun, 06 Nov {year} 08:49:37 GMT");
            assert_eq!(http_date(&date), None, "{date}");
        }
    }

    #[test]
    fn control_urls() {
        let url: ControlUrl = "https://Headscale.Example:8443/".parse().unwrap();
        assert_eq!(url.to_string(), "https://headscale.example:8443");
        assert_eq!(url.0.port, 8443);
        let url: ControlUrl = "https://[::1]".parse().unwrap();
        assert_eq!((url.0.host.as_str(), url.0.port), ("::1", 443));
        assert_eq!(url.to_string(), "https://[::1]");
        let url: ControlUrl = "http://127.0.0.1".parse().unwrap();
        assert_eq!((url.0.port, url.0.tls), (80, false));
        for bad in [
            "ftp://x",
            "https://",
            "https://x/path",
            "https://x:port",
            "https://u@x",
        ] {
            assert!(bad.parse::<ControlUrl>().is_err(), "{bad}");
        }
    }

    #[test]
    fn decode_errors_name_the_field() {
        let error = decode::<MapResponse>(
            "/machine/map",
            br#"{"KeepAlive": false, "PeersChanged": [{"ID": 1}, {"ID": 2, "Key": "nodekey:zz"}]}"#,
        )
        .unwrap_err();
        let text = error.to_string();
        assert!(
            text.starts_with("control: /machine/map: cannot read PeersChanged[1].Key: "),
            "{text}"
        );
        let error = decode::<RegisterResponse>("/machine/register", b"\"x\"").unwrap_err();
        assert!(
            error
                .to_string()
                .starts_with("control: /machine/register: cannot read the response: "),
            "{error}"
        );
        assert!(decode::<RegisterResponse>("/machine/register", b"{} x").is_err());
    }

    #[test]
    fn decompresses_concatenated_frames() {
        let one = ruzstd::encoding::compress_to_vec(
            &br#"{"KeepAlive":"#[..],
            ruzstd::encoding::CompressionLevel::Fastest,
        );
        let two = ruzstd::encoding::compress_to_vec(
            &b"true}"[..],
            ruzstd::encoding::CompressionLevel::Fastest,
        );
        let joined = [one, two].concat();
        let json = decompress(&joined).unwrap();
        let response: MapResponse = serde_json::from_slice(&json).unwrap();
        assert!(response.keep_alive);
        assert!(decompress(b"not zstd").is_err());
    }
}
