//! The optional HTTP port: panel files, login and the WebSocket transport.
//!
//! | Path | Method | Purpose |
//! | --- | --- | --- |
//! | `/api/login` | `POST` | `{"username","password"}` → session cookie |
//! | `/api/logout` | `POST` | Ends the session |
//! | `/api/session` | `GET` | The session's account, level and expiry |
//! | `/api/control` | `GET` (WebSocket) | The control protocol, one JSON-RPC message per text message |
//! | anything else | `GET`, `HEAD` | Panel files, or a page saying this build has none |
//!
//! The WebSocket runs the same dispatch as the local socket (see
//! [`crate::server`]): same methods, events, message limit and operation
//! level checks. Each request runs as the session's account: its level is
//! checked and its name is the actor of changes.
use crate::{
    DEFAULT_MESSAGE_LIMIT, DEFAULT_REPLY_LIMIT, EventSource, Handler,
    auth::{Auth, LoginError},
    frame::{Frame, FrameError},
    server::{Gate, Transport, connection},
};
use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use http_body_util::{BodyExt, Full, Limited};
use hyper::{
    Method, Request, Response, StatusCode,
    body::Incoming,
    header::{self, HeaderMap, HeaderValue},
    server::conn::http1,
    service::service_fn,
    upgrade::OnUpgrade,
};
use hyper_util::rt::{TokioIo, TokioTimer};
use rivulet_tls::ServerConfig;
use serde_json::json;
use std::{
    fmt, io,
    net::SocketAddr,
    num::NonZeroUsize,
    sync::{Arc, Mutex, RwLock},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    sync::watch,
    task::{JoinHandle, JoinSet},
};
use tokio_tungstenite::{
    WebSocketStream,
    tungstenite::{
        Message,
        handshake::derive_accept_key,
        protocol::{CloseFrame, Role, WebSocketConfig, frame::coding::CloseCode},
    },
};

/// Name of the session cookie.
pub const SESSION_COOKIE: &str = "rivulet_session";
/// Path of the WebSocket transport.
pub const CONTROL_PATH: &str = "/api/control";
const LOGIN_BODY_LIMIT: usize = 4096;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
const NO_PANEL: &str = "<!doctype html>\n<html lang=\"en\"><head><meta charset=\"utf-8\">\
<title>Rivulet</title></head><body><h1>No panel in this build</h1>\
<p>This rivulet was built without the <code>panel</code> feature. \
The control protocol is still available over WebSocket at <code>/api/control</code>.</p>\
<p lang=\"zh\">这个构建不含面板。</p></body></html>\n";

/// Panel files compiled into the executable.
#[derive(Clone, Copy)]
pub struct Assets {
    files: &'static [(&'static str, &'static [u8])],
}
impl Assets {
    /// Files by path relative to the site root, without a leading slash,
    /// such as `index.html` or `assets/app-1a2b.js`.
    pub const fn new(files: &'static [(&'static str, &'static [u8])]) -> Self {
        Self { files }
    }
    fn get(&self, path: &str) -> Option<&'static [u8]> {
        self.files.iter().find(|(p, _)| *p == path).map(|(_, b)| *b)
    }
}
impl fmt::Debug for Assets {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list()
            .entries(self.files.iter().map(|(p, _)| p))
            .finish()
    }
}

/// Limits of an HTTP listener.
#[derive(Clone, Debug)]
pub struct HttpOptions {
    /// Maximum JSON bytes per WebSocket message in either direction.
    pub message_limit: NonZeroUsize,
    /// Maximum JSON bytes per message sent to a client.
    pub reply_limit: NonZeroUsize,
    /// Maximum concurrent connections, HTTP and WebSocket together.
    pub connection_limit: NonZeroUsize,
}
impl Default for HttpOptions {
    fn default() -> Self {
        Self {
            message_limit: DEFAULT_MESSAGE_LIMIT.try_into().unwrap(),
            reply_limit: DEFAULT_REPLY_LIMIT.try_into().unwrap(),
            connection_limit: 64.try_into().unwrap(),
        }
    }
}

struct Shared<H, E> {
    handler: Arc<H>,
    events: Arc<E>,
    auth: Arc<Auth>,
    assets: Option<Assets>,
    options: HttpOptions,
    tls: RwLock<Option<ServerConfig>>,
}

/// A listening HTTP port. Dropping it, or [`HttpServer::stop`], closes the
/// port and every connection accepted on it.
pub struct HttpServer {
    local_addr: SocketAddr,
    /// The listening socket, for handing it over; only this server holds it.
    socket: Arc<rivulet_transport::Listener>,
    tls: Box<dyn Fn(Option<ServerConfig>) + Send + Sync>,
    task: Option<JoinHandle<()>>,
}
impl fmt::Debug for HttpServer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpServer")
            .field("local_addr", &self.local_addr)
            .finish_non_exhaustive()
    }
}
impl Drop for HttpServer {
    fn drop(&mut self) {
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}

impl HttpServer {
    /// Binds `addr` and starts serving. With `tls`, every connection must
    /// complete a TLS handshake first.
    pub async fn bind<H: Handler, E: EventSource>(
        addr: SocketAddr,
        tls: Option<ServerConfig>,
        handler: Arc<H>,
        events: Arc<E>,
        auth: Arc<Auth>,
        assets: Option<Assets>,
        options: HttpOptions,
    ) -> io::Result<Self> {
        if Frame::new(options.reply_limit.get())
            .json(&json!({"jsonrpc":"2.0","id":null,"error":crate::RpcError::too_large()}))
            .is_err()
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Message limit cannot fit a terminal error",
            ));
        }
        let listener = std::net::TcpListener::bind(addr)?;
        Self::serve_listener(listener, tls, handler, events, auth, assets, options)
    }

    /// Starts serving on a bound listening socket, such as one another
    /// process handed over (an upgrade).
    pub fn serve_listener<H: Handler, E: EventSource>(
        listener: std::net::TcpListener,
        tls: Option<ServerConfig>,
        handler: Arc<H>,
        events: Arc<E>,
        auth: Arc<Auth>,
        assets: Option<Assets>,
        options: HttpOptions,
    ) -> io::Result<Self> {
        if Frame::new(options.reply_limit.get())
            .json(&json!({"jsonrpc":"2.0","id":null,"error":crate::RpcError::too_large()}))
            .is_err()
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Message limit cannot fit a terminal error",
            ));
        }
        let local_addr = listener.local_addr()?;
        let socket = rivulet_transport::Listener::from_bound(local_addr, listener)?;
        let shared = Arc::new(Shared {
            handler,
            events,
            auth,
            assets,
            options,
            tls: RwLock::new(tls),
        });
        let weak = Arc::downgrade(&shared);
        let task = tokio::spawn(accept(socket.clone(), shared));
        Ok(Self {
            local_addr,
            socket,
            tls: Box::new(move |tls| {
                if let Some(shared) = weak.upgrade() {
                    *shared.tls.write().unwrap() = tls;
                }
            }),
            task: Some(task),
        })
    }

    /// The bound address, with port 0 resolved.
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// A handle on the listening socket that can duplicate it, for another
    /// process to take over ([`HttpServer::serve_listener`]), as long as
    /// this server runs.
    pub fn handle(&self) -> std::sync::Weak<std::net::TcpListener> {
        self.socket.socket_handle()
    }

    /// Follows the listening socket across recovery for a later daemon upgrade.
    pub fn handover(&self) -> std::sync::Weak<rivulet_transport::Listener> {
        Arc::downgrade(&self.socket)
    }

    /// Replaces the TLS configuration for new connections; `None` serves
    /// plain HTTP.
    pub fn set_tls(&self, tls: Option<ServerConfig>) {
        (self.tls)(tls);
    }

    /// Closes the port and every connection, returning once they are gone.
    pub async fn stop(mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
            let _ = task.await;
        }
    }
}

async fn accept<H: Handler, E: EventSource>(
    listener: Arc<rivulet_transport::Listener>,
    shared: Arc<Shared<H, E>>,
) {
    let mut tasks = JoinSet::new();
    let cancel = rivulet_core::cancel::CancellationToken::new();
    let _ = listener
        .accept_loop_observed(
            &cancel,
            || shared.handler.socket_failed("control.http"),
            |stream, peer| {
                while tasks.try_join_next().is_some() {}
                if tasks.len() >= shared.options.connection_limit.get() {
                    return;
                }
                let shared = shared.clone();
                tasks.spawn(async move {
                    let tls = shared.tls.read().unwrap().clone();
                    match tls {
                        None => serve(stream, peer, false, &shared).await,
                        Some(tls) => {
                            if let Ok(Ok(stream)) =
                                tokio::time::timeout(HANDSHAKE_TIMEOUT, tls.accept(stream)).await
                            {
                                serve(stream, peer, true, &shared).await;
                            }
                        }
                    }
                });
            },
        )
        .await;
}

type Body = Full<Bytes>;
/// A WebSocket handshake accepted on this connection: the pending upgrade
/// and the session it runs as.
type Upgrade = Arc<Mutex<Option<(OnUpgrade, String)>>>;

async fn serve<S, H, E>(stream: S, peer: SocketAddr, secure: bool, shared: &Arc<Shared<H, E>>)
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    H: Handler,
    E: EventSource,
{
    let upgrade: Upgrade = Arc::default();
    let service = {
        let shared = shared.clone();
        let upgrade = upgrade.clone();
        service_fn(move |request| {
            let shared = shared.clone();
            let upgrade = upgrade.clone();
            async move {
                Ok::<_, std::convert::Infallible>(
                    route(request, peer, secure, &shared, &upgrade).await,
                )
            }
        })
    };
    let served = http1::Builder::new()
        .timer(TokioTimer::new())
        .header_read_timeout(HANDSHAKE_TIMEOUT)
        .serve_connection(TokioIo::new(stream), service)
        .with_upgrades()
        .await;
    let pending = upgrade.lock().unwrap().take();
    if served.is_err() {
        return;
    }
    if let Some((on_upgrade, token)) = pending
        && let Ok(upgraded) = on_upgrade.await
    {
        websocket(TokioIo::new(upgraded), token, shared).await;
    }
}

async fn websocket<S, H, E>(stream: S, token: String, shared: &Shared<H, E>)
where
    S: AsyncRead + AsyncWrite + Unpin + Send,
    H: Handler,
    E: EventSource,
{
    let limit = shared.options.message_limit.get();
    let config = WebSocketConfig::default()
        .max_message_size(Some(limit))
        .max_frame_size(Some(limit));
    let mut transport =
        WsTransport(WebSocketStream::from_raw_socket(stream, Role::Server, Some(config)).await);
    // Never fires: the listener's task is aborted to stop it.
    let (_stop, stop) = watch::channel(());
    let auth = shared.auth.clone();
    let result = connection(
        &mut transport,
        shared.handler.as_ref(),
        shared.events.as_ref(),
        shared.options.reply_limit.get(),
        stop,
        Gate::Session {
            auth: &auth,
            token: token.clone(),
        },
    )
    .await;
    let reason = if result.is_ok() && auth.session(&token).is_none() {
        Some(CloseFrame {
            code: CloseCode::Policy,
            reason: "session ended".into(),
        })
    } else {
        None
    };
    let _ = transport.0.close(reason).await;
}

struct WsTransport<S>(WebSocketStream<S>);
impl<S: AsyncRead + AsyncWrite + Unpin + Send> Transport for &mut WsTransport<S> {
    async fn recv(&mut self) -> Result<Option<Vec<u8>>, FrameError> {
        use tokio_tungstenite::tungstenite::Error;
        loop {
            return match self.0.next().await {
                None | Some(Ok(Message::Close(_))) => Ok(None),
                Some(Ok(Message::Text(text))) => Ok(Some(text.as_bytes().to_vec())),
                Some(Ok(Message::Binary(bytes))) => Ok(Some(bytes.to_vec())),
                Some(Ok(Message::Ping(_) | Message::Pong(_) | Message::Frame(_))) => continue,
                Some(Err(Error::Capacity(_))) => Err(FrameError::Limit),
                Some(Err(Error::ConnectionClosed | Error::AlreadyClosed)) => Ok(None),
                Some(Err(Error::Io(e))) => Err(FrameError::Io(e)),
                Some(Err(e)) => Err(FrameError::Io(io::Error::new(
                    io::ErrorKind::InvalidData,
                    e.to_string(),
                ))),
            };
        }
    }
    async fn send(&mut self, frame: Frame) -> io::Result<()> {
        let text = String::from_utf8(frame.into_bytes())
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        self.0.send(Message::text(text)).await.map_err(|e| match e {
            tokio_tungstenite::tungstenite::Error::Io(e) => e,
            e => io::Error::other(e.to_string()),
        })
    }
}

fn response(
    status: StatusCode,
    content_type: &'static str,
    body: impl Into<Bytes>,
) -> Response<Body> {
    let mut response = Response::new(Full::new(body.into()));
    *response.status_mut() = status;
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    response
}

fn json_response(status: StatusCode, value: serde_json::Value) -> Response<Body> {
    let mut response = response(status, "application/json", value.to_string());
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

fn error(status: StatusCode, message: &str) -> Response<Body> {
    json_response(status, json!({ "error": message }))
}

async fn route<H: Handler, E: EventSource>(
    request: Request<Incoming>,
    peer: SocketAddr,
    secure: bool,
    shared: &Shared<H, E>,
    upgrade: &Upgrade,
) -> Response<Body> {
    let path = request.uri().path().to_owned();
    let method = request.method().clone();
    match path.as_str() {
        "/api/login" if method == Method::POST => login(request, peer, secure, &shared.auth).await,
        "/api/logout" if method == Method::POST => logout(&request, secure, &shared.auth),
        "/api/session" if method == Method::GET => {
            match cookie(request.headers()).and_then(|token| shared.auth.session(&token)) {
                Some(info) => json_response(
                    StatusCode::OK,
                    json!({"username": info.username, "level": info.level, "expires_at_ms": info.expires_at_ms}),
                ),
                None => error(StatusCode::UNAUTHORIZED, "not logged in"),
            }
        }
        CONTROL_PATH if method == Method::GET => handshake(request, secure, &shared.auth, upgrade),
        "/api/login" | "/api/logout" | "/api/session" | CONTROL_PATH => {
            error(StatusCode::METHOD_NOT_ALLOWED, "method not allowed")
        }
        p if p.starts_with("/api/") => error(StatusCode::NOT_FOUND, "not found"),
        _ if method == Method::GET || method == Method::HEAD => {
            let mut response = static_file(shared.assets.as_ref(), &path);
            if method == Method::HEAD {
                *response.body_mut() = Full::new(Bytes::new());
            }
            response
        }
        _ => error(StatusCode::METHOD_NOT_ALLOWED, "method not allowed"),
    }
}

/// The session cookie's value, if the request carries one.
fn cookie(headers: &HeaderMap) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(name, _)| *name == SESSION_COOKIE)
        .map(|(_, value)| value.to_owned())
}

/// Whether the request's `Origin`, when present, is this server as the
/// browser reached it. Browsers always send `Origin` on WebSocket handshakes
/// and cross-origin POSTs; other clients may leave it out.
fn origin_allowed(headers: &HeaderMap, secure: bool) -> bool {
    let Some(origin) = headers.get(header::ORIGIN) else {
        return true;
    };
    let Some(host) = headers.get(header::HOST).and_then(|h| h.to_str().ok()) else {
        return false;
    };
    let scheme = if secure { "https" } else { "http" };
    origin
        .to_str()
        .is_ok_and(|origin| origin.eq_ignore_ascii_case(&format!("{scheme}://{host}")))
}

fn session_cookie(value: &str, max_age: Duration, secure: bool) -> HeaderValue {
    let mut cookie = format!(
        "{SESSION_COOKIE}={value}; Path=/; Max-Age={}; HttpOnly; SameSite=Strict",
        max_age.as_secs()
    );
    if secure {
        cookie.push_str("; Secure");
    }
    HeaderValue::try_from(cookie).expect("cookie is ASCII")
}

async fn login(
    request: Request<Incoming>,
    peer: SocketAddr,
    secure: bool,
    auth: &Auth,
) -> Response<Body> {
    if !origin_allowed(request.headers(), secure) {
        return error(StatusCode::FORBIDDEN, "origin not allowed");
    }
    let is_json = request
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next())
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("application/json"));
    if !is_json {
        return error(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "expected application/json",
        );
    }
    let body = Limited::new(request.into_body(), LOGIN_BODY_LIMIT).collect();
    // Anybody can start one, and it holds one of the connections there are.
    let body = match tokio::time::timeout(HANDSHAKE_TIMEOUT, body).await {
        Ok(Ok(body)) => body,
        Ok(Err(_)) => return error(StatusCode::PAYLOAD_TOO_LARGE, "request body too large"),
        Err(_) => return error(StatusCode::REQUEST_TIMEOUT, "request body too slow"),
    };
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Credentials {
        username: String,
        password: String,
    }
    let Ok(credentials) = serde_json::from_slice::<Credentials>(&body.to_bytes()) else {
        return error(
            StatusCode::BAD_REQUEST,
            "expected {\"username\": ..., \"password\": ...}",
        );
    };
    match auth
        .login(peer.ip(), &credentials.username, &credentials.password)
        .await
    {
        Ok(session) => {
            let info = auth.session(&session.token);
            let mut response = json_response(
                StatusCode::OK,
                info.map_or(json!({}), |info| {
                    json!({"username": info.username, "level": info.level, "expires_at_ms": info.expires_at_ms})
                }),
            );
            response.headers_mut().insert(
                header::SET_COOKIE,
                session_cookie(&session.token, session.ttl, secure),
            );
            response
        }
        Err(LoginError::Rejected) => {
            error(StatusCode::UNAUTHORIZED, "invalid username or password")
        }
        Err(LoginError::Throttled(wait)) => {
            let secs = wait.as_secs() + u64::from(wait.subsec_nanos() > 0);
            let mut response = error(
                StatusCode::TOO_MANY_REQUESTS,
                "too many failed logins; try again later",
            );
            response
                .headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from(secs));
            response
        }
    }
}

fn logout(request: &Request<Incoming>, secure: bool, auth: &Auth) -> Response<Body> {
    if !origin_allowed(request.headers(), secure) {
        return error(StatusCode::FORBIDDEN, "origin not allowed");
    }
    if let Some(token) = cookie(request.headers()) {
        auth.logout(&token);
    }
    let mut response = response(StatusCode::NO_CONTENT, "application/json", Bytes::new());
    response.headers_mut().insert(
        header::SET_COOKIE,
        session_cookie("", Duration::ZERO, secure),
    );
    response
}

fn handshake(
    mut request: Request<Incoming>,
    secure: bool,
    auth: &Auth,
    upgrade: &Upgrade,
) -> Response<Body> {
    let headers = request.headers();
    let has_token = |name: header::HeaderName, token: &str| {
        headers
            .get_all(name)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|v| v.split(','))
            .any(|v| v.trim().eq_ignore_ascii_case(token))
    };
    if !has_token(header::UPGRADE, "websocket") || !has_token(header::CONNECTION, "upgrade") {
        return error(
            StatusCode::UPGRADE_REQUIRED,
            "expected a WebSocket handshake",
        );
    }
    if headers
        .get(header::SEC_WEBSOCKET_VERSION)
        .map(HeaderValue::as_bytes)
        != Some(b"13")
    {
        let mut response = error(StatusCode::BAD_REQUEST, "unsupported WebSocket version");
        response.headers_mut().insert(
            header::SEC_WEBSOCKET_VERSION,
            HeaderValue::from_static("13"),
        );
        return response;
    }
    let Some(key) = headers.get(header::SEC_WEBSOCKET_KEY) else {
        return error(StatusCode::BAD_REQUEST, "missing Sec-WebSocket-Key");
    };
    if !origin_allowed(headers, secure) {
        return error(StatusCode::FORBIDDEN, "origin not allowed");
    }
    let Some(token) = cookie(headers).filter(|t| auth.session(t).is_some()) else {
        return error(StatusCode::UNAUTHORIZED, "not logged in");
    };
    let accept = derive_accept_key(key.as_bytes());
    let Some(on_upgrade) = request.extensions_mut().remove::<OnUpgrade>() else {
        return error(StatusCode::BAD_REQUEST, "connection cannot be upgraded");
    };
    *upgrade.lock().unwrap() = Some((on_upgrade, token));
    let mut response = Response::new(Full::new(Bytes::new()));
    *response.status_mut() = StatusCode::SWITCHING_PROTOCOLS;
    let headers = response.headers_mut();
    headers.insert(header::UPGRADE, HeaderValue::from_static("websocket"));
    headers.insert(header::CONNECTION, HeaderValue::from_static("Upgrade"));
    headers.insert(
        header::SEC_WEBSOCKET_ACCEPT,
        HeaderValue::try_from(accept).expect("Base64 is ASCII"),
    );
    response
}

fn content_type(path: &str) -> &'static str {
    match path.rsplit_once('.').map(|(_, ext)| ext) {
        Some("html") => "text/html; charset=utf-8",
        Some("js" | "mjs") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json" | "map") => "application/json",
        Some("webmanifest") => "application/manifest+json",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("ico") => "image/x-icon",
        Some("woff2") => "font/woff2",
        Some("txt") => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

fn static_file(assets: Option<&Assets>, path: &str) -> Response<Body> {
    let Some(assets) = assets else {
        return response(StatusCode::NOT_FOUND, "text/html; charset=utf-8", NO_PANEL);
    };
    let relative = path.trim_start_matches('/');
    let relative = if relative.is_empty() {
        "index.html"
    } else {
        relative
    };
    let (name, body) = match assets.get(relative) {
        Some(body) => (relative, body),
        // Client-side routes (no file extension) get the application.
        None if !relative.rsplit('/').next().unwrap_or("").contains('.') => {
            match assets.get("index.html") {
                Some(body) => ("index.html", body),
                None => return error(StatusCode::NOT_FOUND, "not found"),
            }
        }
        None => return error(StatusCode::NOT_FOUND, "not found"),
    };
    let mut response = response(StatusCode::OK, content_type(name), Bytes::from_static(body));
    let cache = if name.starts_with("assets/") {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origin_rules() {
        let mut headers = HeaderMap::new();
        assert!(origin_allowed(&headers, false), "non-browser client");
        headers.insert(header::HOST, HeaderValue::from_static("127.0.0.1:9090"));
        headers.insert(
            header::ORIGIN,
            HeaderValue::from_static("http://127.0.0.1:9090"),
        );
        assert!(origin_allowed(&headers, false));
        assert!(!origin_allowed(&headers, true), "scheme must match");
        headers.insert(
            header::ORIGIN,
            HeaderValue::from_static("http://evil.example"),
        );
        assert!(!origin_allowed(&headers, false));
        headers.remove(header::HOST);
        headers.insert(
            header::ORIGIN,
            HeaderValue::from_static("http://127.0.0.1:9090"),
        );
        assert!(!origin_allowed(&headers, false), "no Host to compare with");
    }

    #[test]
    fn cookies() {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::COOKIE,
            HeaderValue::from_static("a=b; rivulet_session=abc; c=d"),
        );
        assert_eq!(cookie(&headers).as_deref(), Some("abc"));
        assert_eq!(
            session_cookie("x", Duration::from_secs(5), true),
            "rivulet_session=x; Path=/; Max-Age=5; HttpOnly; SameSite=Strict; Secure"
        );
    }

    #[test]
    fn static_files() {
        static FILES: &[(&str, &[u8])] = &[("index.html", b"<html>"), ("assets/app-1.js", b"js")];
        let assets = Assets::new(FILES);
        let get = |path| static_file(Some(&assets), path);
        assert_eq!(get("/").status(), StatusCode::OK);
        assert_eq!(get("/connections").status(), StatusCode::OK, "client route");
        assert_eq!(get("/missing.js").status(), StatusCode::NOT_FOUND);
        let js = get("/assets/app-1.js");
        assert_eq!(
            js.headers()[header::CONTENT_TYPE],
            "text/javascript; charset=utf-8"
        );
        assert!(
            js.headers()[header::CACHE_CONTROL]
                .to_str()
                .unwrap()
                .contains("immutable")
        );
        assert_eq!(static_file(None, "/").status(), StatusCode::NOT_FOUND);
    }
}
