//! The server side of the WebSocket transport, for tests until an
//! inbound takes WebSocket connections; configurations cannot enable it.
//!
//! It accepts both of sing-box's early data forms and answers like
//! Xray's server where they differ: a `Sec-WebSocket-Protocol` that
//! carried early data is sent back.
use super::{accept as accept_key, conn};
use crate::http1::{self, Lines};
use base64ct::{Base64UrlUnpadded, Encoding};
use rivulet_core::{buf::BufPool, stream::Duplex};
use std::io;

/// How the server takes connections.
#[derive(Debug, Clone)]
pub struct ServerOptions {
    /// Buffers.
    pub pool: BufPool,
    /// The path to accept, starting with `/`.
    pub path: String,
    /// Read early data (sing-box's `max_early_data` on the server: only
    /// whether it is nonzero matters).
    pub early_data: bool,
    /// The header with early data; empty reads it from the path after
    /// `path`.
    pub early_data_header_name: String,
    /// Accept permessage-deflate (only to test that clients refuse it).
    pub accept_extensions: bool,
}

/// An accepted connection.
#[derive(Debug)]
pub struct Accepted {
    /// The request's headers, in order.
    pub headers: Vec<(String, String)>,
    /// The request target.
    pub target: String,
    /// The connection; early data comes first.
    pub stream: Duplex,
}

/// Reads the handshake from `lower` and answers it. A request that is not
/// a WebSocket upgrade to `path` gets a `404` and an error.
pub async fn accept(mut lower: Duplex, options: &ServerOptions) -> io::Result<Accepted> {
    let (head, leftover) = http1::read_head(&mut lower.recv).await?;
    let request = http1::parse_request(&head)?;
    let early = match check(&request, options) {
        Ok(early) => early,
        Err(e) => {
            let mut lines = Lines::default();
            lines.push("Content-Length", "0");
            let _ = http1::send(
                &mut lower.send,
                &lines.response("404 Not Found"),
                &options.pool,
            )
            .await;
            return Err(e);
        }
    };
    let key = request.header("Sec-WebSocket-Key").unwrap_or_default();
    let mut lines = Lines::default();
    lines.push("Upgrade", "websocket");
    lines.push("Connection", "Upgrade");
    lines.push("Sec-WebSocket-Accept", &accept_key(key));
    if let Some(protocol) = request.header("Sec-WebSocket-Protocol") {
        lines.push("Sec-WebSocket-Protocol", protocol);
    }
    if options.accept_extensions {
        lines.push("Sec-WebSocket-Extensions", "permessage-deflate");
    }
    http1::send(
        &mut lower.send,
        &lines.response("101 Switching Protocols"),
        &options.pool,
    )
    .await?;
    let mut stream = conn::open(lower, conn::Role::Server, leftover, options.pool.clone());
    let early = (!early.is_empty()).then(|| {
        let mut buf = options.pool.allocate(0, early.len(), 0);
        buf.append(&early);
        buf
    });
    stream.recv = http1::prepended(early, stream.recv);
    Ok(Accepted {
        headers: request.headers,
        target: request.target,
        stream,
    })
}

/// Validates the request; returns its early data.
fn check(request: &http1::Request, options: &ServerOptions) -> io::Result<Vec<u8>> {
    let refuse = |m: &str| io::Error::new(io::ErrorKind::InvalidData, m.to_owned());
    if request.method != "GET" {
        return Err(refuse("not a GET"));
    }
    if !request
        .header("Upgrade")
        .is_some_and(|v| v.eq_ignore_ascii_case("websocket"))
        || !http1::lists(request.header("Connection"), "upgrade")
        || request.header("Sec-WebSocket-Version") != Some("13")
        || request
            .header("Sec-WebSocket-Key")
            .is_none_or(str::is_empty)
    {
        return Err(refuse("not a WebSocket upgrade"));
    }
    let decode = |s: &str| Base64UrlUnpadded::decode_vec(s).map_err(|_| refuse("bad early data"));
    if options.early_data && options.early_data_header_name.is_empty() {
        let Some(rest) = request.target.strip_prefix(&options.path) else {
            return Err(refuse("wrong path"));
        };
        return decode(rest);
    }
    let path = request.target.split('?').next().unwrap_or_default();
    if path != options.path {
        return Err(refuse("wrong path"));
    }
    if options.early_data
        && let Some(value) = request.header(&options.early_data_header_name)
    {
        return decode(value);
    }
    Ok(Vec::new())
}
