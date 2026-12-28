//! The WebSocket transport: each carrier is one WebSocket connection, every
//! chunk one binary frame.
//!
//! **The handshake looks like Chrome's.** The request has Chrome's headers in
//! Chrome's order, as `net/websockets/websocket_stream.cc`,
//! `websocket_basic_handshake_stream.cc` and
//! `net/http/http_network_transaction.cc` build them at naiveproxy's pinned
//! commit (`Host`, `Connection`, `Pragma`, `Cache-Control`, `User-Agent`,
//! `Upgrade`, `Origin`, `Sec-WebSocket-Version`, `Accept-Encoding`,
//! `Accept-Language`, `Sec-WebSocket-Key`, `Sec-WebSocket-Extensions`),
//! checked against a real Chrome by `rivulet-conformance websocket`. Like
//! Chrome it offers permessage-deflate; a server that accepts it is refused,
//! since compression is not implemented. TLS under it offers only `http/1.1`
//! ([`Transport::alpn`](crate::settings::Transport::alpn)).
//!
//! **Configured headers** replace Chrome's in place (`User-Agent`,
//! `Origin`, …) or go after `Accept-Language`; `Host` sets the host. The
//! host otherwise is the TLS server name, else the server, with the port
//! when it is not the scheme's default.
//!
//! **Early data** (sing-box's fields): with `max_early_data`, the
//! handshake waits for the first write and carries up to that many bytes
//! of it, base64url without padding, in the header
//! `early_data_header_name`, or appended to the path when the name is
//! empty. A longer write is cut there and the rest goes in frames after
//! the server's answer. Without early data the handshake completes before
//! the carrier is handed out, as sing-box does: Xray's server (gorilla)
//! drops a connection whose client sent frames before the `101`.
//!
//! **Closing** ends both directions: WebSocket has no half-close (the
//! carrier says so in [`CarrierInfo::half_close`]).
mod conn;
mod frame;
pub mod server;

use crate::{
    carrier::{Carrier, CarrierInfo, StreamLayer},
    http1::{self, Lines},
    io_error, lazy,
    settings::transport::WebSocket,
};
use base64ct::{Base64, Base64UrlUnpadded, Encoding};
use rivulet_core::{buf::BufPool, component::BoxFuture, error::FlowError};
use std::io;

/// RFC 6455's GUID for `Sec-WebSocket-Accept`.
const GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
/// The extensions Chrome offers.
const EXTENSIONS: &str = "permessage-deflate; client_max_window_bits";
/// Headers the transport writes itself.
pub(crate) const RESERVED: &[&str] = &[
    "Host",
    "Connection",
    "Upgrade",
    "Sec-WebSocket-Key",
    "Sec-WebSocket-Version",
    "Sec-WebSocket-Extensions",
    "Sec-WebSocket-Protocol",
];

/// The `Sec-WebSocket-Accept` for `key`.
pub(crate) fn accept(key: &str) -> String {
    Base64::encode_string(&rivulet_tls::crypto::sha1(&[
        key.as_bytes(),
        GUID.as_bytes(),
    ]))
}

/// A fresh `Sec-WebSocket-Key`.
fn new_key() -> String {
    let mut key = [0; 16];
    rivulet_tls::crypto::random(&mut key);
    Base64::encode_string(&key)
}

/// Where early data goes.
#[derive(Debug, Clone)]
enum EarlyData {
    /// Appended to the path (sing-box's form when the header name is empty).
    Path,
    /// In this header.
    Header(String),
}

/// The WebSocket [`StreamLayer`].
#[derive(Debug, Clone)]
pub struct WebSocketLayer {
    path: String,
    /// Header lines before `Sec-WebSocket-Key`.
    lines: Lines,
    /// A configured `Sec-WebSocket-Protocol`.
    protocol: Option<String>,
    max_early_data: usize,
    early_data: EarlyData,
    pool: BufPool,
}

impl WebSocketLayer {
    /// The layer for `settings`, over TLS when `secure`; `name` is what
    /// the host falls back to (see [`crate::http1::default_name`]) and
    /// `port` the server's.
    pub fn new(settings: &WebSocket, name: &str, port: u16, secure: bool, pool: BufPool) -> Self {
        let configured_host = settings
            .headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case("Host"))
            .and_then(|(_, v)| v.first())
            .map(String::as_str);
        let host = http1::host(configured_host, name, port, secure);
        let mut lines = http1::chrome_upgrade(&host, secure, true);
        lines.merge(&settings.headers, RESERVED);
        let protocol = settings
            .headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case("Sec-WebSocket-Protocol"))
            .and_then(|(_, v)| v.first())
            .cloned();
        let early_data = if settings.early_data_header_name.is_empty() {
            EarlyData::Path
        } else {
            EarlyData::Header(settings.early_data_header_name.clone())
        };
        Self {
            path: settings.path.clone(),
            lines,
            protocol,
            max_early_data: settings.max_early_data as usize,
            early_data,
            pool,
        }
    }

    /// The request head with `key` and `early` data.
    fn request(&self, key: &str, early: &[u8]) -> Vec<u8> {
        let mut lines = self.lines.clone();
        let mut path = self.path.clone();
        let mut protocol = self.protocol.clone();
        if !early.is_empty() {
            let encoded = Base64UrlUnpadded::encode_string(early);
            match &self.early_data {
                EarlyData::Path => path.push_str(&encoded),
                EarlyData::Header(name) if name.eq_ignore_ascii_case("Sec-WebSocket-Protocol") => {
                    protocol = Some(encoded);
                }
                EarlyData::Header(name) => lines.set(name, &encoded),
            }
        }
        lines.push("Sec-WebSocket-Key", key);
        lines.push("Sec-WebSocket-Extensions", EXTENSIONS);
        if let Some(protocol) = protocol {
            lines.push("Sec-WebSocket-Protocol", &protocol);
        }
        lines.request(&path)
    }
}

/// Checks the server's answer to a request with `key`.
fn check_response(response: &http1::Response, key: &str) -> io::Result<()> {
    let refuse = |message: String| {
        lazy::rejection(io::Error::new(io::ErrorKind::ConnectionRefused, message))
    };
    if response.status != 101 {
        return Err(refuse(format!(
            "the WebSocket server answered HTTP {}",
            response.status
        )));
    }
    if !response
        .header("Upgrade")
        .is_some_and(|v| v.eq_ignore_ascii_case("websocket"))
        || !http1::lists(response.header("Connection"), "upgrade")
    {
        return Err(refuse("the server did not upgrade to WebSocket".into()));
    }
    if response.header("Sec-WebSocket-Accept") != Some(accept(key).as_str()) {
        return Err(refuse("wrong Sec-WebSocket-Accept".into()));
    }
    if let Some(extensions) = response.header("Sec-WebSocket-Extensions")
        && !extensions.trim().is_empty()
    {
        return Err(refuse(format!(
            "the WebSocket server accepted an extension, which is not supported: {extensions}"
        )));
    }
    Ok(())
}

/// The client's handshake when it goes with the first write.
struct Early {
    layer: WebSocketLayer,
    key: String,
}

impl conn::Upgrade for Early {
    fn max_early_data(&self) -> usize {
        self.layer.max_early_data
    }
    fn request(&mut self, early: &[u8]) -> Vec<u8> {
        self.layer.request(&self.key, early)
    }
    fn response(&mut self, head: &[u8]) -> io::Result<()> {
        let (response, _) = http1::parse_response(head)
            .map_err(lazy::rejection)?
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "incomplete head"))?;
        check_response(&response, &self.key)
    }
}

impl StreamLayer for WebSocketLayer {
    fn info(&self, below: CarrierInfo) -> CarrierInfo {
        CarrierInfo {
            multiplexed: below.multiplexed,
            half_close: false,
        }
    }
    fn wrap<'a>(&'a self, below: Carrier) -> BoxFuture<'a, Result<Carrier, FlowError>> {
        Box::pin(async move {
            let Carrier {
                mut stream,
                alpn,
                local_addr,
                info,
                ..
            } = below;
            let key = new_key();
            let stream = if self.max_early_data > 0 {
                conn::early(
                    stream,
                    Box::new(Early {
                        layer: self.clone(),
                        key,
                    }),
                    self.pool.clone(),
                )
            } else {
                let request = self.request(&key, &[]);
                let (response, leftover) = http1::exchange(&mut stream, &request, &self.pool)
                    .await
                    .map_err(io_error)?;
                check_response(&response, &key).map_err(io_error)?;
                conn::open(stream, conn::Role::Client, leftover, self.pool.clone())
            };
            Ok(Carrier {
                headroom: stream.send.headroom(),
                stream,
                alpn,
                local_addr,
                info: self.info(info),
            })
        })
    }
}

#[cfg(test)]
mod tests;
