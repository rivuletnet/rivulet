//! A minimal HTTP client for remote resources: one `GET` per connection
//! through any [`Dialer`], over TLS with the kernel's Chrome profile for
//! `https` URLs (HTTP/2 when the server negotiates it, HTTP/1.1 otherwise),
//! with conditional requests, redirects and a size limit.
use bytes::Bytes;
use flate2::write::{GzDecoder, ZlibDecoder};
use rivulet_config::rules::HttpUrl;
use rivulet_control::RuleSetErrorKind;
use rivulet_core::reason::{Reason, ReasonCode};
use rivulet_core::{
    addr::{DomainName, Target},
    buf::BufPool,
    compat,
    component::Dialer,
    error::{FlowError, FlowErrorKind},
    flow::{FlowContext, Network},
    generation::Generation,
    stream::Duplex,
    tag::Tag,
};
use rivulet_tls::{ChromeProfile, ClientConfig, ServerName};
use std::{net::IpAddr, net::SocketAddr, path::Path, sync::LazyLock, time::Duration};
use tokio::io::{
    AsyncBufRead, AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader,
};

/// Redirects followed before giving up.
const MAX_REDIRECTS: usize = 5;
/// Largest response head accepted.
const MAX_HEAD: usize = 64 << 10;
/// For what is no provider's: rule sets and icons.
pub(crate) const USER_AGENT: &str = concat!("rivulet/", env!("CARGO_PKG_VERSION"));

pub(crate) async fn read_limited(path: &Path, limit: usize) -> Result<Vec<u8>, Failure> {
    use RuleSetErrorKind::{Read, TooLarge};
    let meta = tokio::fs::metadata(path)
        .await
        .map_err(|e| Failure::new(Read, e.to_string(), Reason::resource_read()))?;
    if !meta.is_file() {
        return Err(Failure::new(
            Read,
            "resource path is not a regular file",
            Reason::resource_read(),
        ));
    }
    if meta.len() > limit as u64 {
        return Err(Failure::new(
            TooLarge,
            "resource file is too large",
            Reason::download_too_large(limit),
        ));
    }
    let file = tokio::fs::File::open(path)
        .await
        .map_err(|e| Failure::new(Read, e.to_string(), Reason::resource_read()))?;
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .await
        .map_err(|e| Failure::new(Read, e.to_string(), Reason::resource_read()))?;
    if bytes.len() > limit {
        return Err(Failure::new(
            TooLarge,
            "resource file is too large",
            Reason::download_too_large(limit),
        ));
    }
    Ok(bytes)
}

/// Cache validators of the copy the client already has.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Validators {
    pub etag: Option<String>,
    pub last_modified: Option<String>,
}

/// The answer to a download.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Fetched {
    /// `304 Not Modified`: the copy the validators describe is current.
    NotModified {
        userinfo: Option<String>,
        name: Option<String>,
        interval: Option<Duration>,
    },
    /// `200 OK` with the whole body and its validators.
    Content {
        /// Empty when the body went to a file ([`Client::get_into`]).
        body: Vec<u8>,
        validators: Validators,
        userinfo: Option<String>,
        /// What the provider calls this.
        name: Option<String>,
        /// How often it wants to be asked.
        interval: Option<Duration>,
    },
}

/// Why a download failed: the kind for programs, the message for people.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Failure {
    pub kind: RuleSetErrorKind,
    pub message: String,
    pub reason: Reason,
}
impl Failure {
    pub fn new(kind: RuleSetErrorKind, message: impl Into<String>, reason: Reason) -> Self {
        Self {
            kind,
            message: message.into(),
            reason,
        }
    }

    pub fn refused(&self) -> bool {
        is_refusal(&self.reason)
    }

    /// Refusal of a refresh ends any run of transient failures. Without
    /// usable content the first download is still urgent.
    pub fn retry_attempts(&self, previous: u32, cached: bool) -> u32 {
        if cached && self.refused() {
            0
        } else {
            previous.saturating_add(1)
        }
    }

    /// A direct retry must not hide a transient error on the first path.
    fn after_retry(self, first: Self) -> Self {
        if self.refused() && !first.refused() {
            first
        } else {
            self
        }
    }

    pub fn with_message(mut self, message: String) -> Self {
        self.message = message;
        self
    }
}
impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl From<rivulet_config::import::ContentError> for Failure {
    fn from(error: rivulet_config::import::ContentError) -> Self {
        Self::new(
            RuleSetErrorKind::InvalidContent,
            error.to_string(),
            error.reason(),
        )
    }
}

pub(crate) fn is_refusal(reason: &Reason) -> bool {
    matches!(
        reason.code,
        ReasonCode::DownloadRefused | ReasonCode::DownloadNotFound
    )
}

/// What a status that brings no content says, in the words of its cause.
fn refused(status: u16) -> Failure {
    let reason = match status {
        401 | 403 => Reason::download_refused(status),
        404 | 410 => Reason::download_not_found(status),
        429 => Reason::download_busy(status),
        500..=599 => Reason::download_server_error(status),
        _ => Reason::download_status(status),
    };
    Failure::new(RuleSetErrorKind::Status, format!("HTTP {status}"), reason)
}

/// Stored next to the content, including when no download has succeeded yet.
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct Retry {
    pub failure: Failure,
    pub attempts: u32,
    pub checked_ms: u64,
    pub due_ms: u64,
}

impl Retry {
    /// The retry after a check that failed at `checked_ms`: the time the
    /// caller reports and persists. Zero attempts means the normal schedule.
    pub fn new(
        failure: Failure,
        previous: u32,
        interval: Duration,
        checked_ms: u64,
        cached: bool,
    ) -> Self {
        use crate::remote::{at, backoff, jittered, random};
        let attempts = failure.retry_attempts(previous, cached);
        // Trying again soon would only download the same again.
        let wait = if attempts == 0 || failure.kind == RuleSetErrorKind::TooLarge {
            interval
        } else {
            backoff(attempts, interval)
        };
        let due_ms = at(checked_ms, jittered(wait, random()));
        Self {
            failure,
            attempts,
            checked_ms,
            due_ms,
        }
    }

    pub fn load(content: &Path) -> Option<Self> {
        let bytes = std::fs::read(content.with_extension("retry.json")).ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    pub fn save(&self, content: &Path) -> std::io::Result<()> {
        let bytes = serde_json::to_vec(self)?;
        crate::remote::write_atomic_file(&content.with_extension("retry.json"), &bytes)
    }

    pub fn clear(content: &Path) -> Result<(), Failure> {
        match std::fs::remove_file(content.with_extension("retry.json")) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(Failure::new(
                RuleSetErrorKind::Cache,
                e.to_string(),
                Reason::resource_cache(),
            )),
        }
    }
}

/// First downloads share one deadline. Only the fetch is cancelled, so its
/// result is recorded before the configuration starts serving.
#[derive(Clone, Copy)]
pub(crate) struct FirstDownload {
    deadline: tokio::time::Instant,
    wait: Duration,
}

impl FirstDownload {
    pub fn new(wait: Duration) -> Self {
        Self {
            deadline: tokio::time::Instant::now() + wait,
            wait,
        }
    }

    pub async fn fetch<T>(
        first: Option<Self>,
        work: impl Future<Output = Result<T, Failure>>,
    ) -> Result<T, Failure> {
        let Some(first) = first else {
            return work.await;
        };
        tokio::time::timeout_at(first.deadline, work)
            .await
            .map_err(|_| {
                let ms = crate::latency::millis(first.wait);
                Failure::new(
                    RuleSetErrorKind::Timeout,
                    format!("resource was not downloaded within {ms} ms"),
                    Reason::download_timeout(ms),
                )
            })?
    }
}

/// Downloads and probes share the standard Chrome roots. Additional download
/// roots are validated at startup and never used by probes.
pub(crate) struct HttpTls {
    standard: LazyLock<Result<ClientConfig, String>>,
    custom: Option<ClientConfig>,
}

impl HttpTls {
    pub fn new(extra_ca: Option<&[u8]>) -> Result<Self, crate::EngineError> {
        use crate::EngineError::InvalidRequest;
        let custom = extra_ca
            .map(|pem| {
                ClientConfig::builder(ChromeProfile::v154())
                    .add_ca_pem(pem)
                    .map_err(|e| InvalidRequest(format!("download CA: {e}")))?
                    .build()
                    .map_err(|e| InvalidRequest(format!("download TLS: {e}")))
            })
            .transpose()?;
        Ok(Self {
            standard: LazyLock::new(|| {
                ClientConfig::builder(ChromeProfile::v154())
                    .build()
                    .map_err(|e| e.to_string())
            }),
            custom,
        })
    }

    pub fn standard(&self) -> Result<&ClientConfig, String> {
        self.standard.as_ref().map_err(Clone::clone)
    }

    fn download(&self) -> Result<&ClientConfig, String> {
        self.custom.as_ref().map_or_else(|| self.standard(), Ok)
    }
}

/// A way out for downloads.
#[derive(Clone, Copy)]
pub(crate) struct Road<'a> {
    pub dialer: &'a dyn Dialer,
    pub tls: &'a HttpTls,
    pub pool: &'a BufPool,
}

impl<'a> Road<'a> {
    /// The client of the resource `tag`.
    pub fn client(self, tag: &'a Tag, limit: usize, user_agent: &'a str) -> Client<'a> {
        Client {
            dialer: self.dialer,
            tls: self.tls,
            pool: self.pool,
            tag,
            limit,
            user_agent,
        }
    }
}

/// What a download goes through.
pub(crate) struct Client<'a> {
    pub dialer: &'a dyn Dialer,
    pub tls: &'a HttpTls,
    pub pool: &'a BufPool,
    /// Names the connections, as the inbound tag of their flow context.
    pub tag: &'a Tag,
    /// Largest body accepted.
    pub limit: usize,
    pub user_agent: &'a str,
}

pub(crate) struct IconResponse {
    pub status: u16,
    pub location: Option<String>,
    pub validators: Validators,
    pub bytes: Vec<u8>,
}

struct Response {
    status: u16,
    location: Option<String>,
    validators: Validators,
    userinfo: Option<String>,
    name: Option<String>,
    interval: Option<Duration>,
}

/// Where the body of a `200 OK` goes.
#[derive(Default)]
struct Body {
    bytes: Vec<u8>,
    /// Takes the body instead of `bytes`.
    file: Option<tokio::fs::File>,
    /// For byte-exact package transfers, also across a direct retry.
    transfer: Option<Transfer>,
    /// An HTTPS update source must stay on HTTPS across all redirects.
    require_tls: bool,
    /// Some servers compress whatever the request accepts.
    unpack: Option<Unpack>,
    /// How many unpacked bytes there are, and may be.
    unpacked: usize,
    limit: usize,
    /// Only the beginning of the HTML document is needed to find its icons.
    prefix: bool,
}

struct Transfer {
    offset: usize,
    progress: Box<dyn Fn(u64) + Send + Sync>,
}

impl Body {
    fn range(&self) -> Option<String> {
        let n = self.transfer.as_ref()?.offset;
        (n > 0).then(|| format!("bytes={n}-"))
    }

    /// A full reply to Range restarts at zero. Accept only the requested
    /// suffix of the signed representation, without a content coding.
    fn remaining(
        &mut self,
        status: u16,
        total: usize,
        range: Option<&str>,
        encoding: Option<&str>,
    ) -> Result<usize, String> {
        let Some(transfer) = &mut self.transfer else {
            return Ok(total);
        };
        if encoding.is_some_and(|v| !v.eq_ignore_ascii_case("identity")) {
            return Err("expected an uncompressed package".into());
        }
        if status == 200 {
            transfer.offset = 0;
        } else {
            let start = transfer.offset;
            if start == 0
                || start >= total
                || range != Some(&format!("bytes {start}-{}/{total}", total - 1))
            {
                return Err("unexpected content-range".into());
            }
        }
        Ok(total - transfer.offset)
    }

    /// Forgets what an earlier answer left, and expects about `size` bytes.
    async fn restart(
        &mut self,
        size: usize,
        limit: usize,
        encoding: Option<&str>,
    ) -> Result<(), String> {
        self.unpack = match encoding.map(str::to_ascii_lowercase).as_deref() {
            None | Some("" | "identity") => None,
            Some("gzip" | "x-gzip") => Some(Unpack::Gzip(GzDecoder::new(Vec::new()))),
            Some("deflate") => Some(Unpack::Deflate(ZlibDecoder::new(Vec::new()))),
            Some(_) => return Err("the server sent an unknown content encoding".into()),
        };
        (self.unpacked, self.limit) = (0, limit);
        self.bytes.clear();
        match &mut self.file {
            None => self.bytes.reserve_exact(size),
            Some(file) => {
                use tokio::io::AsyncSeekExt;
                let offset = self.transfer.as_ref().map_or(0, |t| t.offset as u64);
                file.set_len(offset).await.map_err(not_stored)?;
                file.seek(std::io::SeekFrom::Start(offset))
                    .await
                    .map_err(not_stored)?;
            }
        }
        Ok(())
    }
    async fn push(&mut self, data: &[u8]) -> Result<(), String> {
        let Some(mut unpack) = self.unpack.take() else {
            return self.store(data).await;
        };
        // In small steps: what a few bytes unpack to has no bound of its own.
        for part in data.chunks(4 << 10) {
            let plain = unpack.write(part).map_err(|e| format!("receive: {e}"))?;
            self.unpacked += plain.len();
            if self.unpacked > self.limit {
                return Err(too_large(self.limit));
            }
            self.store(&plain).await?;
        }
        self.unpack = Some(unpack);
        Ok(())
    }
    /// The body is complete.
    async fn finish(&mut self) -> Result<(), String> {
        let Some(mut unpack) = self.unpack.take() else {
            return Ok(());
        };
        let plain = unpack.finish().map_err(|e| format!("receive: {e}"))?;
        self.unpacked += plain.len();
        if self.unpacked > self.limit {
            return Err(too_large(self.limit));
        }
        self.store(&plain).await
    }
    async fn store(&mut self, data: &[u8]) -> Result<(), String> {
        match &mut self.file {
            None => self.bytes.extend_from_slice(data),
            Some(file) => {
                file.write_all(data).await.map_err(not_stored)?;
                if let Some(t) = &mut self.transfer {
                    t.offset += data.len();
                    (t.progress)(t.offset as u64);
                }
            }
        }
        Ok(())
    }
}
/// Undoes a content encoding.
enum Unpack {
    Gzip(GzDecoder<Vec<u8>>),
    Deflate(ZlibDecoder<Vec<u8>>),
}
impl Unpack {
    fn write(&mut self, data: &[u8]) -> std::io::Result<Vec<u8>> {
        use std::io::Write;
        match self {
            Self::Gzip(decoder) => {
                decoder.write_all(data)?;
                Ok(std::mem::take(decoder.get_mut()))
            }
            Self::Deflate(decoder) => {
                decoder.write_all(data)?;
                Ok(std::mem::take(decoder.get_mut()))
            }
        }
    }
    fn finish(&mut self) -> std::io::Result<Vec<u8>> {
        match self {
            Self::Gzip(decoder) => {
                decoder.try_finish()?;
                Ok(std::mem::take(decoder.get_mut()))
            }
            Self::Deflate(decoder) => {
                decoder.try_finish()?;
                Ok(std::mem::take(decoder.get_mut()))
            }
        }
    }
}

const NOT_STORED: &str = "cannot store the download";
fn not_stored(e: std::io::Error) -> String {
    format!("{NOT_STORED}: {e}")
}

impl Client<'_> {
    /// One hop only. Icon discovery checks every destination itself and
    /// never uses the automatic direct retry of general downloads.
    pub(crate) async fn icon(
        &self,
        url: &HttpUrl,
        validators: &Validators,
        homepage: bool,
    ) -> Result<IconResponse, Failure> {
        let mut body = Body {
            prefix: homepage,
            ..Default::default()
        };
        let response = tokio::time::timeout(
            Duration::from_secs(3),
            self.once(self.dialer, url, validators, &mut body),
        )
        .await
        .map_err(|_| {
            Failure::new(
                RuleSetErrorKind::Timeout,
                "icon timed out",
                Reason::download_timeout(3000),
            )
        })??;
        Ok(IconResponse {
            status: response.status,
            location: response.location,
            validators: response.validators,
            bytes: body.bytes,
        })
    }

    /// Downloads `url`, sending `validators` as a conditional request and
    /// following redirects. Statuses other than 200 and 304 fail.
    pub async fn get(
        &self,
        url: &HttpUrl,
        validators: &Validators,
        cached: bool,
    ) -> Result<Fetched, Failure> {
        self.fetch(url, validators, cached, &mut Body::default())
            .await
    }

    /// As [`Client::get`], with the body written to `file`.
    pub async fn get_into(
        &self,
        url: &HttpUrl,
        validators: &Validators,
        cached: bool,
        file: std::fs::File,
    ) -> Result<Fetched, Failure> {
        let mut file = tokio::fs::File::from_std(file);
        file.set_max_buf_size(64 << 10);
        let mut body = Body {
            file: Some(file),
            ..Default::default()
        };
        let fetched = self.fetch(url, validators, cached, &mut body).await?;
        if let Some(file) = &mut body.file {
            file.flush().await.map_err(|e| {
                let kind = RuleSetErrorKind::Cache;
                Failure::new(kind, not_stored(e), Reason::resource_cache())
            })?;
        }
        Ok(fetched)
    }

    /// Follow the feed's redirects without weakening its transport.
    pub async fn update_metadata(&self, url: &HttpUrl) -> Result<Fetched, Failure> {
        let mut body = Body {
            require_tls: url.tls,
            ..Default::default()
        };
        self.fetch(url, &Validators::default(), false, &mut body)
            .await
    }

    /// Resume a package into a private file. The caller checks its full
    /// size and digest, including the already present prefix.
    pub async fn resume(
        &self,
        url: &HttpUrl,
        file: std::fs::File,
        offset: usize,
        progress: impl Fn(u64) + Send + Sync + 'static,
    ) -> Result<(), String> {
        let mut file = tokio::fs::File::from_std(file);
        file.set_max_buf_size(64 << 10);
        let mut body = Body {
            file: Some(file),
            require_tls: url.tls,
            transfer: Some(Transfer {
                offset,
                progress: Box::new(progress),
            }),
            ..Default::default()
        };
        let fetched = self
            .fetch(url, &Validators::default(), false, &mut body)
            .await;
        let file = body.file.as_mut().unwrap();
        file.flush().await.map_err(not_stored)?;
        if !matches!(fetched.map_err(|e| e.message)?, Fetched::Content { .. }) {
            return Err("expected a package".into());
        }
        file.sync_all().await.map_err(not_stored)
    }

    async fn fetch(
        &self,
        url: &HttpUrl,
        validators: &Validators,
        cached: bool,
        body: &mut Body,
    ) -> Result<Fetched, Failure> {
        use RuleSetErrorKind::{Redirect, Status};
        let mut url = url.clone();
        let mut retried = false;
        let timeout = if body.transfer.is_some() {
            Duration::from_secs(30 * 60)
        } else {
            crate::remote::DOWNLOAD_TIMEOUT
        };
        let mut deadline = tokio::time::Instant::now() + timeout;
        for _ in 0..=MAX_REDIRECTS {
            if body.require_tls && !url.tls {
                return Err(Failure::new(
                    Redirect,
                    "insecure update redirect",
                    Reason::download_redirect(),
                ));
            }
            let attempt = self
                .attempt(self.dialer, &url, validators, deadline, body)
                .await;
            let response = match attempt {
                Err(e)
                    if !retried
                        && matches!(
                            e.kind,
                            RuleSetErrorKind::Connect
                                | RuleSetErrorKind::Tls
                                | RuleSetErrorKind::Http
                                | Status
                                | RuleSetErrorKind::Timeout
                        )
                        && e.reason.code
                            != rivulet_core::reason::ReasonCode::KernelPolicyDenied =>
                {
                    let Some(direct) = self.dialer.direct_retry(e.reason.code.as_str()) else {
                        return Err(e);
                    };
                    retried = true;
                    deadline = tokio::time::Instant::now() + timeout;
                    self.attempt(direct.as_ref(), &url, validators, deadline, body)
                        .await
                        // Initial downloads and imports report the actual
                        // response, even when the configured route was unavailable.
                        .map_err(|second| {
                            if cached {
                                second.after_retry(e)
                            } else {
                                second
                            }
                        })?
                }
                other => other?,
            };
            match response.status {
                200 => {
                    return Ok(Fetched::Content {
                        body: std::mem::take(&mut body.bytes),
                        validators: response.validators,
                        userinfo: response.userinfo,
                        name: response.name,
                        interval: response.interval,
                    });
                }
                304 => {
                    return Ok(Fetched::NotModified {
                        userinfo: response.userinfo,
                        name: response.name,
                        interval: response.interval,
                    });
                }
                301 | 302 | 303 | 307 | 308 => {
                    let location = response.location.ok_or_else(|| {
                        Failure::new(
                            Redirect,
                            format!("HTTP {} without a location", response.status),
                            Reason::download_redirect(),
                        )
                    })?;
                    url = url.join(&location).map_err(|e| {
                        let shown = rivulet_config::control::hide_query(&location);
                        Failure::new(
                            Redirect,
                            format!("redirect to '{shown}': {e}"),
                            Reason::download_redirect(),
                        )
                    })?;
                }
                status => return Err(refused(status)),
            }
        }
        Err(Failure::new(
            Redirect,
            "too many redirects",
            Reason::download_redirect(),
        ))
    }

    async fn attempt(
        &self,
        dialer: &dyn Dialer,
        url: &HttpUrl,
        validators: &Validators,
        deadline: tokio::time::Instant,
        body: &mut Body,
    ) -> Result<Response, Failure> {
        let response = tokio::time::timeout_at(deadline, self.once(dialer, url, validators, body))
            .await
            .map_err(|_| {
                Failure::new(
                    RuleSetErrorKind::Timeout,
                    "download timed out",
                    Reason::download_timeout(crate::latency::millis(
                        crate::remote::DOWNLOAD_TIMEOUT,
                    )),
                )
            })??;
        if !matches!(response.status, 200 | 304 | 301 | 302 | 303 | 307 | 308) {
            return Err(refused(response.status));
        }
        Ok(response)
    }

    async fn once(
        &self,
        dialer: &dyn Dialer,
        url: &HttpUrl,
        validators: &Validators,
        body: &mut Body,
    ) -> Result<Response, Failure> {
        let opened = open(dialer, self.tag, self.tls, self.pool, url)
            .await
            .map_err(|e| match e {
                OpenError::Address(e) => {
                    Failure::new(RuleSetErrorKind::Address, e, Reason::download_address())
                }
                OpenError::Connect(e) if e.policy_denied() => Failure::new(
                    RuleSetErrorKind::Connect,
                    e.to_string(),
                    Reason::kernel_policy_denied(e.to_string()),
                ),
                OpenError::Connect(e) => Failure::new(
                    RuleSetErrorKind::Connect,
                    format!("connect: {e}"),
                    if e.kind == FlowErrorKind::Dns {
                        Reason::download_dns()
                    } else {
                        Reason::download_connect()
                    },
                ),
                OpenError::Tls(e) => Failure::new(
                    RuleSetErrorKind::Tls,
                    format!("TLS: {e}"),
                    if e.kind == FlowErrorKind::Certificate {
                        Reason::download_certificate()
                    } else {
                        Reason::download_tls()
                    },
                ),
            })?;
        let response = if opened.h2 {
            http2(
                opened.io,
                url,
                validators,
                self.limit,
                self.user_agent,
                body,
            )
            .await
        } else {
            http1(
                opened.io,
                url,
                validators,
                self.limit,
                self.user_agent,
                body,
            )
            .await
        };
        response.map_err(|message| {
            let kind = if message == too_large(self.limit) {
                RuleSetErrorKind::TooLarge
            } else if message.starts_with(NOT_STORED) {
                return Failure::new(RuleSetErrorKind::Cache, message, Reason::resource_cache());
            } else {
                RuleSetErrorKind::Http
            };
            if kind == RuleSetErrorKind::TooLarge {
                Failure::new(kind, message, Reason::download_too_large(self.limit))
            } else {
                Failure::new(kind, message, Reason::download_http())
            }
        })
    }
}

/// A connection [`open`] made, ready for a request.
pub(crate) struct Opened {
    pub io: compat::TokioStream,
    /// TLS negotiated HTTP/2; otherwise speak HTTP/1.1.
    pub h2: bool,
}

/// The stage at which [`open`] failed.
#[derive(Debug)]
pub(crate) enum OpenError {
    /// The URL's host is not a valid address.
    Address(String),
    /// The dialer could not connect.
    Connect(FlowError),
    /// The TLS handshake failed, certificate checks included.
    Tls(FlowError),
}

/// Where `url` points.
fn target(url: &HttpUrl) -> Result<Target, String> {
    Ok(match url.host.parse::<IpAddr>() {
        Ok(ip) => Target::Socket(SocketAddr::new(ip, url.port)),
        Err(_) => Target::Domain(
            DomainName::new(&url.host).map_err(|e| format!("host '{}': {e}", url.host))?,
            url.port,
        ),
    })
}

/// Connects to `url`'s host through `dialer` (the flow context names
/// `tag` as its inbound) and, for `https`, completes TLS with `tls` (the
/// Chrome profile offers `h2` and `http/1.1`).
pub(crate) async fn open(
    dialer: &dyn Dialer,
    tag: &Tag,
    tls: &HttpTls,
    pool: &BufPool,
    url: &HttpUrl,
) -> Result<Opened, OpenError> {
    let stream = connect(dialer, tag, url, ConnectPurpose::Download).await?;
    secure(
        stream,
        || {
            tls.download()
                .map_err(|e| OpenError::Tls(FlowError::new(FlowErrorKind::Certificate, e)))
        },
        pool,
        url,
    )
    .await
}

/// A sweep may borrow existing sessions but should not prewarm idle ones.
#[derive(Clone, Copy)]
pub(crate) enum ConnectPurpose {
    Download,
    Probe,
    Sweep,
}

/// The first half of [`open`]: a connection to `url`'s host.
pub(crate) async fn connect(
    dialer: &dyn Dialer,
    tag: &Tag,
    url: &HttpUrl,
    purpose: ConnectPurpose,
) -> Result<Duplex, OpenError> {
    let target = target(url).map_err(OpenError::Address)?;
    let mut ctx = FlowContext::new(
        Network::Tcp,
        tag.clone(),
        SocketAddr::from(([0, 0, 0, 0], 0)),
        target.clone(),
        Generation(0),
    );
    ctx.latency_probe = !matches!(purpose, ConnectPurpose::Download);
    ctx.retain_session = !matches!(purpose, ConnectPurpose::Sweep);
    dialer
        .connect(&ctx, &target)
        .await
        .map_err(OpenError::Connect)
}

/// The second half of [`open`]: TLS on `stream` for an `https` URL.
pub(crate) async fn secure<'a>(
    stream: Duplex,
    tls: impl FnOnce() -> Result<&'a ClientConfig, OpenError>,
    pool: &BufPool,
    url: &HttpUrl,
) -> Result<Opened, OpenError> {
    if !url.tls {
        return Ok(Opened {
            io: compat::into_tokio(stream, pool.clone()),
            h2: false,
        });
    }
    let name = match url.host.parse::<IpAddr>() {
        Ok(ip) => ServerName::Ip(ip),
        Err(_) => ServerName::Dns(url.host.clone()),
    };
    secure_target(stream, tls()?, pool, &name).await
}

/// Negotiates and verifies target TLS on an already-open connection.
pub(crate) async fn secure_target(
    stream: Duplex,
    tls: &ClientConfig,
    pool: &BufPool,
    name: &ServerName,
) -> Result<Opened, OpenError> {
    let (stream, handshake) = rivulet_transport::tls::connect(stream, tls, name, pool.clone())
        .await
        .map_err(OpenError::Tls)?;
    Ok(Opened {
        io: compat::into_tokio(stream, pool.clone()),
        h2: handshake.alpn.as_deref() == Some(b"h2"),
    })
}

fn header_lines<'a>(
    validators: &'a Validators,
    user_agent: &'a str,
) -> Vec<(&'static str, &'a str)> {
    let mut headers = vec![
        ("user-agent", user_agent),
        ("accept", "*/*"),
        ("accept-encoding", "identity"),
    ];
    if let Some(etag) = &validators.etag {
        headers.push(("if-none-match", etag));
    }
    if let Some(date) = &validators.last_modified {
        headers.push(("if-modified-since", date));
    }
    headers
}

fn too_large(limit: usize) -> String {
    format!("response larger than {} MiB", limit >> 20)
}

async fn http1<S: AsyncRead + AsyncWrite + Unpin>(
    mut io: S,
    url: &HttpUrl,
    validators: &Validators,
    limit: usize,
    user_agent: &str,
    body: &mut Body,
) -> Result<Response, String> {
    let mut request = format!("GET {} HTTP/1.1\r\nhost: {}\r\n", url.path, url.authority());
    for (name, value) in header_lines(validators, user_agent) {
        if value.contains(['\r', '\n']) {
            continue;
        }
        request.push_str(&format!("{name}: {value}\r\n"));
    }
    if let Some(range) = body.range() {
        request.push_str(&format!("range: {range}\r\n"));
    }
    request.push_str("connection: close\r\n\r\n");
    io.write_all(request.as_bytes())
        .await
        .map_err(|e| format!("send: {e}"))?;
    io.flush().await.map_err(|e| format!("send: {e}"))?;
    let mut reader = BufReader::new(io);
    let mut head = Vec::new();
    loop {
        let before = head.len();
        let remaining = (MAX_HEAD + 1 - before) as u64;
        (&mut reader)
            .take(remaining)
            .read_until(b'\n', &mut head)
            .await
            .map_err(|e| format!("receive: {e}"))?;
        if head.len() == before {
            return Err("connection closed before the response".into());
        }
        if head.len() > MAX_HEAD {
            return Err("response head too large".into());
        }
        if head.ends_with(b"\r\n\r\n") || head.ends_with(b"\n\n") {
            break;
        }
    }
    let mut headers = [httparse::EMPTY_HEADER; 64];
    let mut parsed = httparse::Response::new(&mut headers);
    parsed
        .parse(&head)
        .map_err(|e| format!("invalid response: {e}"))?;
    let status = parsed.code.ok_or("invalid response")?;
    let header = |name: &str| {
        parsed
            .headers
            .iter()
            .find(|h| h.name.eq_ignore_ascii_case(name))
            .and_then(|h| std::str::from_utf8(h.value).ok())
            .map(|v| v.trim().to_owned())
    };
    let chunked =
        header("transfer-encoding").is_some_and(|v| v.to_ascii_lowercase().contains("chunked"));
    let length = header("content-length")
        .map(|v| v.parse::<usize>().map_err(|_| "invalid content-length"))
        .transpose()?;
    let encoding = header("content-encoding");
    let mut response = Response {
        status,
        location: header("location"),
        validators: Validators {
            etag: header("etag"),
            last_modified: header("last-modified"),
        },
        userinfo: header("subscription-userinfo"),
        name: rivulet_config::import::served_name(
            header("profile-title").as_deref(),
            header("content-disposition").as_deref(),
        ),
        interval: header("profile-update-interval")
            .as_deref()
            .and_then(rivulet_config::import::hours),
    };
    if status != 200 && !(status == 206 && body.transfer.is_some()) {
        return Ok(response);
    }
    let limit = body.remaining(
        status,
        limit,
        header("content-range").as_deref(),
        encoding.as_deref(),
    )?;
    response.status = 200;
    let length = if body.prefix && !chunked {
        length.map(|n| n.min(limit))
    } else {
        length
    };
    if !body.prefix && length.is_some_and(|length| length > limit) {
        return Err(too_large(limit));
    }
    let size = length.filter(|_| !chunked).unwrap_or_default();
    body.restart(size, limit, encoding.as_deref()).await?;
    let mut written = 0;
    if chunked {
        read_chunked(&mut reader, limit, &mut written, body).await?;
    } else {
        copy_body(&mut reader, length, limit, &mut written, body).await?;
    }
    if !body.prefix {
        body.finish().await?;
    }
    Ok(response)
}

/// Moves `length` bytes of body, or all up to the end when `None`, from
/// `reader` to `body` through the reader's own buffer. `written` counts
/// the body so far, which may not exceed `limit`.
async fn copy_body<R: AsyncBufRead + Unpin>(
    reader: &mut R,
    length: Option<usize>,
    limit: usize,
    written: &mut usize,
    body: &mut Body,
) -> Result<(), String> {
    let mut left = length;
    while left != Some(0) {
        let data = reader
            .fill_buf()
            .await
            .map_err(|e| format!("receive: {e}"))?;
        if data.is_empty() {
            return match left {
                Some(_) => Err("receive: connection closed early".into()),
                None => Ok(()),
            };
        }
        let n = left.map_or(data.len(), |left| left.min(data.len()));
        if body.prefix && n >= limit - *written {
            body.push(&data[..limit - *written]).await?;
            return Ok(());
        }
        if n > limit - *written {
            return Err(too_large(limit));
        }
        body.push(&data[..n]).await?;
        reader.consume(n);
        *written += n;
        left = left.map(|left| left - n);
    }
    Ok(())
}

async fn read_chunked<R: AsyncBufRead + Unpin>(
    reader: &mut R,
    limit: usize,
    written: &mut usize,
    body: &mut Body,
) -> Result<(), String> {
    let receive = |e: std::io::Error| format!("receive: {e}");
    loop {
        let mut line = Vec::new();
        (&mut *reader)
            .take(1024)
            .read_until(b'\n', &mut line)
            .await
            .map_err(receive)?;
        let text = std::str::from_utf8(&line).map_err(|_| "invalid chunk size")?;
        let size = text.split(';').next().unwrap_or_default().trim();
        let size = usize::from_str_radix(size, 16).map_err(|_| "invalid chunk size")?;
        if size == 0 {
            // Trailers, up to the blank line.
            loop {
                let mut trailer = Vec::new();
                (&mut *reader)
                    .take(MAX_HEAD as u64)
                    .read_until(b'\n', &mut trailer)
                    .await
                    .map_err(receive)?;
                if trailer.is_empty() || trailer == b"\r\n" || trailer == b"\n" {
                    return Ok(());
                }
            }
        }
        if body.prefix && size >= limit - *written {
            return copy_body(reader, Some(limit - *written), limit, written, body).await;
        }
        if size > limit - *written {
            return Err(too_large(limit));
        }
        copy_body(reader, Some(size), limit, written, body).await?;
        let mut end = Vec::new();
        (&mut *reader)
            .take(2)
            .read_until(b'\n', &mut end)
            .await
            .map_err(receive)?;
    }
}

async fn http2<S: AsyncRead + AsyncWrite + Unpin + Send + 'static>(
    io: S,
    url: &HttpUrl,
    validators: &Validators,
    limit: usize,
    user_agent: &str,
    body: &mut Body,
) -> Result<Response, String> {
    let h2 = |e: h2::Error| format!("HTTP/2: {e}");
    let (send, connection) = h2::client::handshake(io).await.map_err(h2)?;
    let driver = tokio::spawn(async move {
        let _ = connection.await;
    });
    let _abort = AbortOnDrop(driver);
    let mut send = send.ready().await.map_err(h2)?;
    let mut request = http::Request::get(format!("https://{}{}", url.authority(), url.path));
    for (name, value) in header_lines(validators, user_agent) {
        request = request.header(name, value);
    }
    if let Some(range) = body.range() {
        request = request.header("range", range);
    }
    let request = request.body(()).map_err(|e| format!("request: {e}"))?;
    let (response, _) = send.send_request(request, true).map_err(h2)?;
    let response = response.await.map_err(h2)?;
    let status = response.status().as_u16();
    let header = |name: &str| {
        response
            .headers()
            .get(name)
            .and_then(|v| std::str::from_utf8(v.as_bytes()).ok())
            .map(|v| v.trim().to_owned())
    };
    let mut result = Response {
        status,
        location: header("location"),
        validators: Validators {
            etag: header("etag"),
            last_modified: header("last-modified"),
        },
        userinfo: header("subscription-userinfo"),
        name: rivulet_config::import::served_name(
            header("profile-title").as_deref(),
            header("content-disposition").as_deref(),
        ),
        interval: header("profile-update-interval")
            .as_deref()
            .and_then(rivulet_config::import::hours),
    };
    if status != 200 && !(status == 206 && body.transfer.is_some()) {
        return Ok(result);
    }
    let limit = body.remaining(
        status,
        limit,
        header("content-range").as_deref(),
        header("content-encoding").as_deref(),
    )?;
    result.status = 200;
    body.restart(0, limit, header("content-encoding").as_deref())
        .await?;
    let mut stream = response.into_body();
    let mut written = 0usize;
    while let Some(chunk) = stream.data().await {
        let chunk: Bytes = chunk.map_err(h2)?;
        let _ = stream.flow_control().release_capacity(chunk.len());
        if body.prefix && chunk.len() >= limit - written {
            body.push(&chunk[..limit - written]).await?;
            break;
        }
        if chunk.len() > limit - written {
            return Err(too_large(limit));
        }
        body.push(&chunk).await?;
        written += chunk.len();
    }
    if !body.prefix {
        body.finish().await?;
    }
    Ok(result)
}

struct AbortOnDrop(tokio::task::JoinHandle<()>);
impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[cfg(test)]
mod icon_tests {
    use super::*;

    #[tokio::test]
    async fn only_homepages_can_use_an_incomplete_body() {
        for (headers, data) in [
            ("content-length: 2000000\r\n", "abcd"),
            ("transfer-encoding: chunked\r\n", "2\r\nab\r\n2000\r\ncd"),
            ("", "abcdef"),
        ] {
            for homepage in [true, false] {
                let mut body = Body {
                    prefix: homepage,
                    ..Default::default()
                };
                let (io, mut server) = tokio::io::duplex(1024);
                let response = format!("HTTP/1.1 200 OK\r\n{headers}\r\n{data}");
                server.write_all(response.as_bytes()).await.unwrap();
                let result = http1(
                    io,
                    &HttpUrl::parse("https://example.org/").unwrap(),
                    &Validators::default(),
                    4,
                    USER_AGENT,
                    &mut body,
                )
                .await;
                if homepage {
                    assert_eq!(result.unwrap().status, 200);
                    assert_eq!(&body.bytes, b"abcd");
                } else {
                    assert!(matches!(result, Err(e) if e == too_large(4)));
                }
            }
        }
    }
}

#[cfg(test)]
mod refusal_tests {
    use super::*;

    #[test]
    fn only_definitive_refusals_with_content_return_to_the_normal_interval() {
        let day = Duration::from_secs(86400);
        for status in [401, 403, 404, 410] {
            let denied = refused(status);
            let first = Retry::new(denied.clone(), 0, day, 0, false);
            assert!((30_000..=33_000).contains(&first.due_ms));
            let both = denied.clone().after_retry(refused(403));
            let retry = Retry::new(both, 3, day, 0, true);
            assert!((86_400_000..=95_040_000).contains(&retry.due_ms));
            assert_eq!(retry.attempts, 0);
            for transient in [
                refused(429),
                refused(503),
                Failure::new(
                    RuleSetErrorKind::Timeout,
                    "timeout",
                    Reason::download_timeout(1000),
                ),
            ] {
                for mixed in [
                    transient.clone().after_retry(denied.clone()),
                    denied.clone().after_retry(transient.clone()),
                ] {
                    assert_eq!(mixed, transient);
                    assert!(Retry::new(mixed, 0, day, 0, true).due_ms <= 33_000);
                }
            }
        }
    }
}
