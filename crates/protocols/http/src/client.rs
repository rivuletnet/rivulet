//! Client side of an HTTP/1.1 `CONNECT` tunnel through a proxy.
use rivulet_core::{
    addr::Target,
    error::{FlowError, FlowErrorKind},
};
use rivulet_transport::exchange::Exchange;
use std::{io, net::IpAddr};

/// Longest response head accepted from the proxy.
pub(crate) const MAX_RESPONSE_HEAD: usize = 16 * 1024;
/// Most header fields accepted in the proxy's response.
const MAX_HEADERS: usize = 64;

/// The request target of `CONNECT`: `host:port`, with an IPv6 address in
/// brackets and without a zone.
pub(crate) fn authority(target: &Target) -> String {
    match target {
        Target::Domain(name, port) => format!("{}:{port}", name.as_str()),
        Target::Socket(addr) => match addr.ip().to_canonical() {
            IpAddr::V4(ip) => format!("{ip}:{}", addr.port()),
            IpAddr::V6(ip) => format!("[{ip}]:{}", addr.port()),
        },
    }
}

/// Encodes the `CONNECT` request for `target`, with the
/// `Proxy-Authorization` value when credentials are configured.
pub(crate) fn request(target: &Target, authorization: Option<&str>) -> Vec<u8> {
    let authority = authority(target);
    let mut out = format!("CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n");
    if let Some(value) = authorization {
        out.push_str("Proxy-Authorization: ");
        out.push_str(value);
        out.push_str("\r\n");
    }
    out.push_str("\r\n");
    out.into_bytes()
}

fn io_error(error: io::Error) -> FlowError {
    if error.kind() == io::ErrorKind::UnexpectedEof {
        return FlowError::new(
            FlowErrorKind::Protocol,
            "the HTTP proxy closed the connection before answering CONNECT",
        );
    }
    let kind = match error.kind() {
        io::ErrorKind::ConnectionRefused => FlowErrorKind::Refused,
        io::ErrorKind::TimedOut => FlowErrorKind::Timeout,
        _ => FlowErrorKind::Io,
    };
    FlowError::new(kind, error)
}

/// Translates a refusal into an error. The statuses the HTTP inbound sends
/// for an error kind map back to that kind, so a refusal passes through a
/// chain of HTTP proxies unchanged.
pub(crate) fn status_error(code: u16, reason: &str, authenticated: bool) -> FlowError {
    let kind = match code {
        407 => FlowErrorKind::Auth,
        403 => FlowErrorKind::Rejected,
        504 => FlowErrorKind::Timeout,
        501 | 405 => FlowErrorKind::Unsupported,
        _ => FlowErrorKind::Io,
    };
    let message = match code {
        407 if authenticated => {
            format!("the HTTP proxy rejected the username or password ({code} {reason})")
        }
        407 => format!(
            "the HTTP proxy requires authentication ({code} {reason}), but no username is configured"
        ),
        _ => format!("the HTTP proxy refused CONNECT: {code} {reason}"),
    };
    let error = FlowError::new(kind, message);
    if kind == FlowErrorKind::Auth {
        error
    } else {
        error.with_destination_reply()
    }
}

/// Sends `CONNECT` for `target` and waits for the proxy's answer. A 2xx
/// status opens the tunnel; bytes after the response head stay buffered in
/// `exchange`. `sent` is called once the request went out.
pub(crate) async fn connect(
    exchange: &mut Exchange,
    target: &Target,
    authorization: Option<&str>,
    sent: impl FnOnce(),
) -> Result<(), FlowError> {
    exchange
        .send(&request(target, authorization))
        .await
        .map_err(io_error)?;
    sent();
    let mut head = exchange.need(1).await.map_err(io_error)?;
    loop {
        let mut headers = [httparse::EMPTY_HEADER; MAX_HEADERS];
        let mut response = httparse::Response::new(&mut headers);
        match response.parse(head) {
            Ok(httparse::Status::Complete(len)) => {
                let code = response.code.expect("complete response");
                if (200..300).contains(&code) {
                    exchange.consume(len);
                    return Ok(());
                }
                let reason = response.reason.unwrap_or_default();
                return Err(status_error(code, reason, authorization.is_some()));
            }
            Ok(httparse::Status::Partial) if head.len() < MAX_RESPONSE_HEAD => {}
            Ok(httparse::Status::Partial) => {
                return Err(FlowError::new(
                    FlowErrorKind::Protocol,
                    "the HTTP proxy's response head is too long",
                ));
            }
            Err(e) => {
                return Err(FlowError::new(
                    FlowErrorKind::Protocol,
                    format!("the HTTP proxy sent an invalid response: {e}"),
                ));
            }
        }
        head = exchange.more().await.map_err(io_error)?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rivulet_core::{addr::DomainName, buf::BufPool, compat, stream::Duplex};
    use std::future::poll_fn;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[test]
    fn requests() {
        let domain = Target::Domain(DomainName::new("example.org").unwrap(), 443);
        assert_eq!(
            request(&domain, None),
            b"CONNECT example.org:443 HTTP/1.1\r\nHost: example.org:443\r\n\r\n"
        );
        assert_eq!(
            request(
                &Target::Socket("[fe80::1%3]:22".parse().unwrap()),
                Some("Basic YTpi")
            ),
            b"CONNECT [fe80::1]:22 HTTP/1.1\r\nHost: [fe80::1]:22\r\nProxy-Authorization: Basic YTpi\r\n\r\n"
        );
        assert_eq!(
            authority(&Target::Socket("[::ffff:10.0.0.1]:80".parse().unwrap())),
            "10.0.0.1:80"
        );
    }

    async fn answer(
        responses: &[&[u8]],
        authorization: Option<&str>,
    ) -> (Result<(), FlowError>, Exchange) {
        let pool = BufPool::new(1 << 20);
        let (client, mut server) = tokio::io::duplex(64 * 1024);
        let mut exchange = Exchange::new(compat::from_tokio(client, pool.clone()), pool);
        let target = Target::Socket("127.0.0.1:80".parse().unwrap());
        let responses: Vec<Vec<u8>> = responses.iter().map(|r| r.to_vec()).collect();
        let server_side = async move {
            let mut head = Vec::new();
            while !head.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                server.read_exact(&mut byte).await.unwrap();
                head.push(byte[0]);
            }
            for response in responses {
                server.write_all(&response).await.unwrap();
                tokio::task::yield_now().await;
            }
            // Closing lets an incomplete answer end in EOF.
        };
        let (result, ()) = tokio::join!(
            connect(&mut exchange, &target, authorization, || {}),
            server_side
        );
        (result, exchange)
    }

    #[tokio::test]
    async fn opens_the_tunnel() {
        let (result, exchange) = answer(
            &[
                b"HTTP/1.1 200 Connection",
                b" established\r\nVia: x\r\n",
                b"\r\nearly",
            ],
            None,
        )
        .await;
        result.unwrap();
        let Duplex { mut recv, .. } = exchange.into_duplex();
        let first = poll_fn(|cx| recv.as_mut().poll_recv(cx))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(first.as_slice(), b"early");
        let (result, exchange) = answer(&[b"HTTP/1.0 204 No Content\r\n\r\n"], None).await;
        result.unwrap();
        assert!(exchange.buffered().is_empty());
    }

    #[tokio::test]
    async fn refusals_are_explained() {
        let refused = |r: &'static [u8], auth: Option<&'static str>| async move {
            answer(&[r], auth).await.0.unwrap_err()
        };
        let e = refused(
            b"HTTP/1.1 407 Proxy Authentication Required\r\nContent-Length: 0\r\n\r\n",
            None,
        )
        .await;
        assert_eq!(e.kind, FlowErrorKind::Auth);
        assert!(e.to_string().contains("no username is configured"), "{e}");
        let e = refused(b"HTTP/1.1 407 Nope\r\n\r\n", Some("Basic YTpi")).await;
        assert!(
            e.to_string()
                .contains("rejected the username or password (407 Nope)"),
            "{e}"
        );
        let e = refused(b"HTTP/1.1 403 Forbidden\r\n\r\n", None).await;
        assert_eq!(e.kind, FlowErrorKind::Rejected);
        let e = refused(b"HTTP/1.1 504 Gateway Timeout\r\n\r\n", None).await;
        assert_eq!(e.kind, FlowErrorKind::Timeout);
        let e = refused(b"HTTP/1.1 502 Bad Gateway\r\n\r\n", None).await;
        assert_eq!(e.kind, FlowErrorKind::Io);
        assert!(e.to_string().contains("502 Bad Gateway"), "{e}");
        let e = refused(b"HTTP/1.1 501 Not Implemented\r\n\r\n", None).await;
        assert_eq!(e.kind, FlowErrorKind::Unsupported);
        let e = refused(b"SSH-2.0-OpenSSH\r\n\r\n", None).await;
        assert_eq!(e.kind, FlowErrorKind::Protocol);
        let e = refused(b"HTTP/1.1 200 OK\r\n", None).await;
        assert!(e.to_string().contains("closed the connection"), "{e}");
        let mut long = b"HTTP/1.1 200 OK\r\n".to_vec();
        long.extend(std::iter::repeat_n(b"X-Pad: 0123456789\r\n", 1000).flatten());
        let long: &'static [u8] = long.leak();
        let e = refused(long, None).await;
        assert!(
            e.to_string().contains("too long") || e.to_string().contains("invalid"),
            "{e}"
        );
    }
}
