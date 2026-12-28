//! Client side of the SOCKS5 handshake (RFC 1928, RFC 1929) over an
//! established stream to the server.
use crate::codec::{self, AddrError, MAX_ADDR_LEN};
use rivulet_core::{
    addr::Target,
    error::{FlowError, FlowErrorKind},
};
use rivulet_transport::exchange::Exchange;
use std::io;

/// A handshake failure on the wire: the server closed the stream, broke the
/// protocol or the transport failed.
fn io_error(error: io::Error) -> FlowError {
    if error.kind() == io::ErrorKind::UnexpectedEof {
        return FlowError::new(
            FlowErrorKind::Protocol,
            "the SOCKS5 server closed the connection during the handshake",
        );
    }
    let kind = match error.kind() {
        io::ErrorKind::ConnectionRefused => FlowErrorKind::Refused,
        io::ErrorKind::TimedOut => FlowErrorKind::Timeout,
        _ => FlowErrorKind::Io,
    };
    FlowError::new(kind, error)
}

fn protocol(message: &'static str) -> FlowError {
    FlowError::new(FlowErrorKind::Protocol, message)
}

/// Negotiates authentication and sends `command` for `target`, returning
/// the address the server reported in its success reply (`BND.ADDR`).
/// `sent` is called once the command went out, after the negotiation.
///
/// Messages are sent one at a time, each after the server's answer to the
/// previous one, as RFC 1928 describes; nothing is sent ahead.
pub(crate) async fn handshake(
    exchange: &mut Exchange,
    credentials: Option<&(String, String)>,
    command: u8,
    target: &Target,
    sent: impl FnOnce(),
) -> Result<Target, FlowError> {
    // Greeting: VER, NMETHODS, METHODS. With credentials both methods are
    // offered and the server chooses.
    let greeting: &[u8] = match credentials {
        Some(_) => &[
            codec::VERSION,
            2,
            codec::METHOD_NONE,
            codec::METHOD_PASSWORD,
        ],
        None => &[codec::VERSION, 1, codec::METHOD_NONE],
    };
    exchange.send(greeting).await.map_err(io_error)?;
    let choice = exchange.need(2).await.map_err(io_error)?;
    if choice[0] != codec::VERSION {
        return Err(protocol("the server is not a SOCKS5 server"));
    }
    let method = choice[1];
    exchange.consume(2);
    match (method, credentials) {
        (codec::METHOD_NONE, _) => {}
        (codec::METHOD_PASSWORD, Some(credentials)) => authenticate(exchange, credentials).await?,
        (codec::METHOD_UNACCEPTABLE, None) => {
            return Err(FlowError::new(
                FlowErrorKind::Auth,
                "the SOCKS5 server requires authentication, but no username is configured",
            ));
        }
        (codec::METHOD_UNACCEPTABLE, Some(_)) => {
            return Err(FlowError::new(
                FlowErrorKind::Auth,
                "the SOCKS5 server accepts neither no authentication nor username/password",
            ));
        }
        _ => {
            return Err(protocol(
                "the SOCKS5 server chose a method that was not offered",
            ));
        }
    }
    // Request: VER, CMD, RSV, DST.ADDR, DST.PORT.
    let mut request = [0; 3 + MAX_ADDR_LEN];
    request[..3].copy_from_slice(&[codec::VERSION, command, 0]);
    let n = 3 + codec::encode_target(&mut request[3..], target);
    exchange.send(&request[..n]).await.map_err(io_error)?;
    sent();
    // Reply: VER, REP, RSV, BND.ADDR, BND.PORT. Some servers close right
    // after the first two bytes of a failure reply, so REP is checked first.
    let head = exchange.need(2).await.map_err(io_error)?;
    if head[0] != codec::VERSION {
        return Err(protocol("the SOCKS5 server sent a malformed reply"));
    }
    if head[1] != codec::reply::SUCCEEDED {
        let error = codec::reply_error(head[1]);
        return Err(
            if command == codec::CMD_CONNECT
                && !matches!(
                    error.kind,
                    FlowErrorKind::Unsupported | FlowErrorKind::Protocol
                )
            {
                error.with_destination_reply()
            } else {
                error
            },
        );
    }
    loop {
        let reply = exchange.need(4).await.map_err(io_error)?;
        match codec::parse_target(&reply[3..]) {
            Ok((bound, len)) => {
                exchange.consume(3 + len);
                return Ok(bound);
            }
            Err(AddrError::Incomplete(len)) => {
                exchange.need(3 + len).await.map_err(io_error)?;
            }
            Err(AddrError::UnknownType | AddrError::InvalidDomain) => {
                return Err(protocol("the SOCKS5 server sent a malformed bound address"));
            }
        }
    }
}

/// RFC 1929 username/password authentication.
///
/// A refused login is a [`FlowErrorKind::Auth`] error, as is a server that
/// accepts none of the offered methods.
async fn authenticate(
    exchange: &mut Exchange,
    (username, password): &(String, String),
) -> Result<(), FlowError> {
    // VER, ULEN, UNAME, PLEN, PASSWD; lengths were checked by the settings.
    let mut message = Vec::with_capacity(3 + username.len() + password.len());
    message.extend_from_slice(&[codec::AUTH_VERSION, username.len() as u8]);
    message.extend_from_slice(username.as_bytes());
    message.push(password.len() as u8);
    message.extend_from_slice(password.as_bytes());
    exchange.send(&message).await.map_err(io_error)?;
    // VER, STATUS. Some servers answer with VER 5; only STATUS matters.
    let status = exchange.need(2).await.map_err(io_error)?[1];
    exchange.consume(2);
    if status != 0 {
        return Err(FlowError::new(
            FlowErrorKind::Auth,
            "the SOCKS5 server rejected the username or password",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rivulet_core::{
        addr::DomainName,
        buf::BufPool,
        compat,
        stream::{Duplex, RecvStream},
    };
    use std::{future::poll_fn, pin::Pin};
    use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};

    fn pair() -> (Exchange, DuplexStream) {
        let pool = BufPool::new(1 << 20);
        let (client, server) = tokio::io::duplex(1024);
        (
            Exchange::new(compat::from_tokio(client, pool.clone()), pool),
            server,
        )
    }

    async fn expect(server: &mut DuplexStream, bytes: &[u8]) {
        let mut got = vec![0; bytes.len()];
        server.read_exact(&mut got).await.unwrap();
        assert_eq!(got, bytes);
    }

    async fn first_chunk(recv: &mut Pin<Box<dyn RecvStream>>) -> Vec<u8> {
        poll_fn(|cx| recv.as_mut().poll_recv(cx))
            .await
            .unwrap()
            .unwrap()
            .as_slice()
            .to_vec()
    }

    fn creds() -> (String, String) {
        ("alice".into(), "pw".into())
    }

    #[tokio::test]
    async fn connect_without_authentication() {
        let (mut ex, mut server) = pair();
        let target = Target::Domain(DomainName::new("example.org").unwrap(), 443);
        let server_side = async {
            expect(&mut server, &[5, 1, 0]).await;
            server.write_all(&[5, 0]).await.unwrap();
            let mut req = vec![5, 1, 0, 3, 11];
            req.extend_from_slice(b"example.org");
            req.extend_from_slice(&[1, 187]);
            expect(&mut server, &req).await;
            // The reply and the first tunnel bytes in one write.
            server
                .write_all(&[5, 0, 0, 1, 10, 0, 0, 1, 0x1f, 0x90, b'h', b'i'])
                .await
                .unwrap();
            server
        };
        let (bound, mut server) = tokio::join!(
            handshake(&mut ex, None, codec::CMD_CONNECT, &target, || {}),
            server_side
        );
        assert_eq!(
            bound.unwrap(),
            Target::Socket("10.0.0.1:8080".parse().unwrap())
        );
        let Duplex { mut recv, .. } = ex.into_duplex();
        assert_eq!(first_chunk(&mut recv).await, b"hi");
        server.write_all(b"more").await.unwrap();
        assert_eq!(first_chunk(&mut recv).await, b"more");
    }

    #[tokio::test]
    async fn password_authentication() {
        let (mut ex, mut server) = pair();
        let target = Target::Socket("[2001:db8::1]:53".parse().unwrap());
        let server_side = async {
            expect(&mut server, &[5, 2, 0, 2]).await;
            server.write_all(&[5, 2]).await.unwrap();
            expect(&mut server, b"\x01\x05alice\x02pw").await;
            server.write_all(&[1, 0]).await.unwrap();
            let mut req = vec![5, 3, 0, 4];
            req.extend_from_slice(
                &"2001:db8::1"
                    .parse::<std::net::Ipv6Addr>()
                    .unwrap()
                    .octets(),
            );
            req.extend_from_slice(&[0, 53]);
            expect(&mut server, &req).await;
            // A reply split across writes, with a domain as BND.ADDR.
            server.write_all(&[5, 0, 0, 3, 5]).await.unwrap();
            server.write_all(b"relay\x04\x38").await.unwrap();
        };
        let creds = creds();
        let (bound, ()) = tokio::join!(
            handshake(
                &mut ex,
                Some(&creds),
                codec::CMD_UDP_ASSOCIATE,
                &target,
                || {}
            ),
            server_side
        );
        assert_eq!(
            bound.unwrap(),
            Target::Domain(DomainName::new("relay").unwrap(), 1080)
        );
        assert!(ex.buffered().is_empty());
    }

    async fn fails(answers: &[&[u8]], credentials: Option<(String, String)>) -> FlowError {
        let (mut ex, mut server) = pair();
        let target = Target::Socket("127.0.0.1:80".parse().unwrap());
        let answers: Vec<Vec<u8>> = answers.iter().map(|a| a.to_vec()).collect();
        let server_side = async move {
            for answer in answers {
                // Read whatever the client sent before answering.
                let mut scratch = [0; 512];
                let _ = server.read(&mut scratch).await.unwrap();
                server.write_all(&answer).await.unwrap();
            }
            drop(server);
        };
        let (result, ()) = tokio::join!(
            handshake(
                &mut ex,
                credentials.as_ref(),
                codec::CMD_CONNECT,
                &target,
                || {}
            ),
            server_side
        );
        result.unwrap_err()
    }

    #[tokio::test]
    async fn failures_are_explained() {
        let e = fails(&[&[5, 1, 0, 2, 2]], Some(creds())).await;
        assert_eq!(e.kind, FlowErrorKind::Protocol);
        let e = fails(&[&[5, 2], &[1, 1]], Some(creds())).await;
        assert_eq!(e.kind, FlowErrorKind::Auth);
        assert!(e.to_string().contains("username or password"), "{e}");
        let e = fails(&[&[5, 0xff]], None).await;
        assert_eq!(e.kind, FlowErrorKind::Auth);
        assert!(e.to_string().contains("requires authentication"), "{e}");
        let e = fails(&[&[5, 0xff]], Some(creds())).await;
        assert_eq!(e.kind, FlowErrorKind::Auth);
        let e = fails(&[&[5, 2]], None).await;
        assert!(e.to_string().contains("not offered"), "{e}");
        let e = fails(&[&[4, 0]], None).await;
        assert!(e.to_string().contains("not a SOCKS5 server"), "{e}");
        // A failure reply cut short after REP.
        let e = fails(&[&[5, 0], &[5, 5]], None).await;
        assert_eq!(e.kind, FlowErrorKind::Refused);
        let e = fails(&[&[5, 0], &[5, 2, 0, 1, 0, 0, 0, 0, 0, 0]], None).await;
        assert_eq!(e.kind, FlowErrorKind::Rejected);
        let e = fails(&[&[5, 0], &[5, 0, 0, 9, 0, 0]], None).await;
        assert!(e.to_string().contains("malformed bound address"), "{e}");
        let e = fails(&[&[5, 0], &[5, 0, 0]], None).await;
        assert!(e.to_string().contains("closed the connection"), "{e}");
        // The server closes at once; the greeting may or may not get out.
        let e = fails(&[], None).await;
        assert!(
            matches!(e.kind, FlowErrorKind::Protocol | FlowErrorKind::Io),
            "{e}"
        );
    }
}
