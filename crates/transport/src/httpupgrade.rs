//! The HTTPUpgrade transport: a WebSocket-looking `GET` with `Upgrade:
//! websocket`, a `101`, then the raw byte stream, without WebSocket's
//! framing.
//!
//! The request has Chrome's WebSocket handshake headers in Chrome's order
//! (see [`crate::ws`]) without `Sec-WebSocket-Extensions`, since nothing is
//! negotiated. `Sec-WebSocket-Key` and `Sec-WebSocket-Version` are sent only
//! with `websocket_key` (Rivulet's own field): sing-box's server refuses a
//! request with a key, Xray's client sends one and Xray's server answers it
//! with `Sec-WebSocket-Accept`, which is then checked.
//!
//! The handshake completes before the carrier is handed out, as sing-box
//! does: Xray's server reads the request through a buffer and loses any
//! bytes that came along with it. After the `101` both directions end
//! independently, as the stream below does.
use crate::{
    carrier::{Carrier, CarrierInfo, StreamLayer},
    http1::{self, Lines},
    io_error, lazy,
    settings::transport::HttpUpgrade,
    ws,
};
use base64ct::{Base64, Encoding};
use rivulet_core::{buf::BufPool, component::BoxFuture, error::FlowError, stream::Duplex};
use std::io;

/// The HTTPUpgrade [`StreamLayer`].
#[derive(Debug, Clone)]
pub struct HttpUpgradeLayer {
    path: String,
    lines: Lines,
    key: bool,
    pool: BufPool,
}

impl HttpUpgradeLayer {
    /// The layer for `settings` (see [`ws::WebSocketLayer::new`] for the
    /// other arguments). The host is `host`, else a configured `Host`
    /// header, else `name` and the port.
    pub fn new(settings: &HttpUpgrade, name: &str, port: u16, secure: bool, pool: BufPool) -> Self {
        let configured = Some(settings.host.as_str())
            .filter(|h| !h.is_empty())
            .or_else(|| {
                settings
                    .headers
                    .iter()
                    .find(|(n, _)| n.eq_ignore_ascii_case("Host"))
                    .and_then(|(_, v)| v.first())
                    .map(String::as_str)
            });
        let host = http1::host(configured, name, port, secure);
        let mut lines = http1::chrome_upgrade(&host, secure, settings.websocket_key);
        lines.merge(&settings.headers, ws::RESERVED);
        Self {
            path: settings.path.clone(),
            lines,
            key: settings.websocket_key,
            pool,
        }
    }

    fn request(&self, key: Option<&str>) -> Vec<u8> {
        let mut lines = self.lines.clone();
        if let Some(key) = key {
            lines.push("Sec-WebSocket-Key", key);
        }
        lines.request(&self.path)
    }
}

fn check_response(response: &http1::Response, key: Option<&str>) -> io::Result<()> {
    let refuse = |message: String| {
        lazy::rejection(io::Error::new(io::ErrorKind::ConnectionRefused, message))
    };
    if response.status != 101 {
        return Err(refuse(format!(
            "the HTTPUpgrade server answered HTTP {}",
            response.status
        )));
    }
    if !response
        .header("Upgrade")
        .is_some_and(|v| v.eq_ignore_ascii_case("websocket"))
        || !http1::lists(response.header("Connection"), "upgrade")
    {
        return Err(refuse("the server did not upgrade".into()));
    }
    if let (Some(key), Some(got)) = (key, response.header("Sec-WebSocket-Accept"))
        && got != ws::accept(key)
    {
        return Err(refuse("wrong Sec-WebSocket-Accept".into()));
    }
    Ok(())
}

impl StreamLayer for HttpUpgradeLayer {
    fn info(&self, below: CarrierInfo) -> CarrierInfo {
        below
    }
    fn wrap<'a>(&'a self, below: Carrier) -> BoxFuture<'a, Result<Carrier, FlowError>> {
        Box::pin(async move {
            let Carrier {
                mut stream,
                alpn,
                local_addr,
                info,
                headroom,
            } = below;
            let key = self.key.then(|| {
                let mut key = [0; 16];
                rivulet_tls::crypto::random(&mut key);
                Base64::encode_string(&key)
            });
            let request = self.request(key.as_deref());
            let (response, leftover) = http1::exchange(&mut stream, &request, &self.pool)
                .await
                .map_err(io_error)?;
            check_response(&response, key.as_deref()).map_err(io_error)?;
            stream.recv = http1::prepended(leftover, stream.recv);
            Ok(Carrier {
                stream,
                alpn,
                local_addr,
                headroom,
                info: self.info(info),
            })
        })
    }
}

/// How the test server takes connections.
#[derive(Debug, Clone)]
pub struct ServerOptions {
    /// Buffers.
    pub pool: BufPool,
    /// The path to accept.
    pub path: String,
    /// Refuse requests with `Sec-WebSocket-Key`, as sing-box's server does.
    pub refuse_key: bool,
}

/// Answers the handshake on `lower` (only for tests; configurations
/// cannot enable it). Returns the request's headers and the stream.
pub async fn accept(
    mut lower: Duplex,
    options: &ServerOptions,
) -> io::Result<(Vec<(String, String)>, Duplex)> {
    let (head, leftover) = http1::read_head(&mut lower.recv).await?;
    let request = http1::parse_request(&head)?;
    let key = request.header("Sec-WebSocket-Key").map(str::to_owned);
    let path = request.target.split('?').next().unwrap_or_default();
    let valid = request.method == "GET"
        && path == options.path
        && request
            .header("Upgrade")
            .is_some_and(|v| v.eq_ignore_ascii_case("websocket"))
        && http1::lists(request.header("Connection"), "upgrade")
        && !(options.refuse_key && key.is_some());
    if !valid {
        let mut lines = Lines::default();
        lines.push("Content-Length", "0");
        let _ = http1::send(
            &mut lower.send,
            &lines.response("404 Not Found"),
            &options.pool,
        )
        .await;
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "not an HTTPUpgrade request for this server",
        ));
    }
    let mut lines = Lines::default();
    lines.push("Connection", "Upgrade");
    lines.push("Upgrade", "websocket");
    if let Some(key) = &key {
        lines.push("Sec-WebSocket-Accept", &ws::accept(key));
    }
    http1::send(
        &mut lower.send,
        &lines.response("101 Switching Protocols"),
        &options.pool,
    )
    .await?;
    lower.recv = http1::prepended(leftover, lower.recv);
    Ok((request.headers, lower))
}
