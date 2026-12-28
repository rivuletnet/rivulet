//! WebSocket and HTTPUpgrade between this crate's clients and test
//! servers over in-memory pipes, and the handshakes byte for byte.
use super::{
    server::{ServerOptions, accept},
    *,
};
use crate::{
    carrier::{Carrier, CarrierInfo, StreamLayer},
    httpupgrade::{self, HttpUpgradeLayer},
    lazy::is_rejection,
    settings::{Transport, transport::HttpUpgrade},
};
use rivulet_core::{
    buf::{Buf, BufPool},
    compat,
    stream::{Duplex, RecvStream, SendStream},
};
use std::{
    future::poll_fn,
    pin::Pin,
    task::{Context, Poll},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, DuplexStream},
    time::timeout,
};

fn pool() -> BufPool {
    BufPool::new(64 << 20)
}

fn settings(value: serde_json::Value) -> Transport {
    let mut errors = Vec::new();
    let t = Transport::parse(&value, "/transport", &mut errors).unwrap();
    assert!(errors.is_empty(), "{errors:?}");
    t
}

fn ws_layer(value: serde_json::Value, secure: bool) -> WebSocketLayer {
    let Transport::WebSocket(ws) = settings(value) else {
        panic!("not ws")
    };
    WebSocketLayer::new(
        &ws,
        "example.com",
        if secure { 443 } else { 8080 },
        secure,
        pool(),
    )
}

/// Splits every received chunk into pieces of 1 to 13 bytes.
struct Chop {
    inner: Pin<Box<dyn RecvStream>>,
    held: Option<Buf>,
    next: usize,
}

impl RecvStream for Chop {
    fn poll_recv(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<Option<Buf>>> {
        let this = &mut *self;
        let mut buf = match this.held.take() {
            Some(buf) => buf,
            None => match std::task::ready!(this.inner.as_mut().poll_recv(cx))? {
                Some(buf) => buf,
                None => return Poll::Ready(Ok(None)),
            },
        };
        this.next = this.next % 13 + 1;
        if buf.as_slice().len() > this.next {
            let piece = buf.split_to(this.next);
            this.held = Some(buf);
            return Poll::Ready(Ok(Some(piece)));
        }
        Poll::Ready(Ok(Some(buf)))
    }
}

fn duplex(io: DuplexStream, chopped: bool) -> Duplex {
    let d = compat::from_tokio(io, pool());
    if chopped {
        Duplex {
            recv: Box::pin(Chop {
                inner: d.recv,
                held: None,
                next: 0,
            }),
            send: d.send,
        }
    } else {
        d
    }
}

fn carrier(stream: Duplex) -> Carrier {
    Carrier {
        headroom: stream.send.headroom(),
        stream,
        alpn: None,
        local_addr: None,
        info: CarrierInfo {
            multiplexed: false,
            half_close: true,
        },
    }
}

async fn send_all(send: &mut Pin<Box<dyn SendStream>>, data: &[u8]) -> io::Result<()> {
    for piece in data.chunks(50_000) {
        poll_fn(|cx| send.as_mut().poll_ready(cx)).await?;
        let mut buf = pool().allocate(send.headroom(), piece.len(), send.tailroom());
        buf.append(piece);
        send.as_mut().start_send(buf)?;
    }
    poll_fn(|cx| send.as_mut().poll_flush(cx)).await
}

async fn recv_exact(recv: &mut Pin<Box<dyn RecvStream>>, n: usize) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    while out.len() < n {
        match poll_fn(|cx| recv.as_mut().poll_recv(cx)).await? {
            Some(b) => out.extend_from_slice(b.as_slice()),
            None => return Err(io::ErrorKind::UnexpectedEof.into()),
        }
    }
    Ok(out)
}

async fn recv_end(recv: &mut Pin<Box<dyn RecvStream>>) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    while let Some(b) = poll_fn(|cx| recv.as_mut().poll_recv(cx)).await? {
        out.extend_from_slice(b.as_slice());
    }
    Ok(out)
}

fn pattern(n: usize, seed: u8) -> Vec<u8> {
    (0..n)
        .map(|i| (i as u8).wrapping_mul(31).wrapping_add(seed))
        .collect()
}

fn ua() -> &'static str {
    rivulet_tls::ChromeProfile::v154().user_agent()
}

#[test]
fn chrome_shaped_requests() {
    let layer = ws_layer(serde_json::json!({"type": "ws", "path": "/ray"}), true);
    let request = String::from_utf8(layer.request("dGhlIHNhbXBsZSBub25jZQ==", &[])).unwrap();
    assert_eq!(
        request,
        format!(
            "GET /ray HTTP/1.1\r\nHost: example.com\r\nConnection: Upgrade\r\nPragma: no-cache\r\n\
             Cache-Control: no-cache\r\nUser-Agent: {}\r\nUpgrade: websocket\r\n\
             Origin: https://example.com\r\nSec-WebSocket-Version: 13\r\n\
             Accept-Encoding: gzip, deflate, br, zstd\r\nAccept-Language: en-US,en;q=0.9\r\n\
             Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
             Sec-WebSocket-Extensions: permessage-deflate; client_max_window_bits\r\n\r\n",
            ua()
        )
    );
    // Without TLS: the port, http origin, no br or zstd. Configured
    // headers replace Chrome's in place or go before the key.
    let layer = ws_layer(
        serde_json::json!({"type": "ws", "headers": {
            "Host": "cdn.example", "User-Agent": "custom", "X-Extra": "1", "Sec-WebSocket-Protocol": "chat"
        }}),
        false,
    );
    let request = String::from_utf8(layer.request("k", &[])).unwrap();
    let lines: Vec<&str> = request.lines().collect();
    assert_eq!(
        lines,
        [
            "GET / HTTP/1.1",
            "Host: cdn.example",
            "Connection: Upgrade",
            "Pragma: no-cache",
            "Cache-Control: no-cache",
            "User-Agent: custom",
            "Upgrade: websocket",
            "Origin: http://cdn.example",
            "Sec-WebSocket-Version: 13",
            "Accept-Encoding: gzip, deflate",
            "Accept-Language: en-US,en;q=0.9",
            "X-Extra: 1",
            "Sec-WebSocket-Key: k",
            "Sec-WebSocket-Extensions: permessage-deflate; client_max_window_bits",
            "Sec-WebSocket-Protocol: chat",
            "",
        ]
    );
    // Early data in the path, or in a header.
    let layer = ws_layer(
        serde_json::json!({"type": "ws", "path": "/ed", "max_early_data": 4}),
        false,
    );
    assert!(
        String::from_utf8(layer.request("k", b"\xfb\xff"))
            .unwrap()
            .starts_with("GET /ed-_8 HTTP/1.1")
    );
    let layer = ws_layer(
        serde_json::json!({"type": "ws", "max_early_data": 4, "early_data_header_name": "Sec-WebSocket-Protocol"}),
        false,
    );
    assert!(
        String::from_utf8(layer.request("k", b"hi"))
            .unwrap()
            .ends_with("Sec-WebSocket-Protocol: aGk\r\n\r\n")
    );
    assert_eq!(
        super::accept("dGhlIHNhbXBsZSBub25jZQ=="),
        "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
    );
}

struct Pair {
    client: Duplex,
    server: tokio::task::JoinHandle<io::Result<server::Accepted>>,
}

async fn pair(transport: serde_json::Value, options: ServerOptions, chopped: bool) -> Pair {
    let (a, b) = tokio::io::duplex(256 << 10);
    let server = tokio::spawn({
        let options = options.clone();
        async move { accept(duplex(b, chopped), &options).await }
    });
    let layer = ws_layer(transport, false);
    let client = layer
        .wrap(carrier(duplex(a, chopped)))
        .await
        .unwrap()
        .stream;
    Pair { client, server }
}

fn server_options(path: &str) -> ServerOptions {
    ServerOptions {
        pool: pool(),
        path: path.into(),
        early_data: false,
        early_data_header_name: String::new(),
        accept_extensions: false,
    }
}

/// Echoes until the end, then closes.
async fn echo(mut stream: Duplex) {
    while let Ok(Some(b)) = poll_fn(|cx| stream.recv.as_mut().poll_recv(cx)).await {
        if send_all(&mut stream.send, b.as_slice()).await.is_err() {
            return;
        }
    }
    let _ = poll_fn(|cx| stream.send.as_mut().poll_close(cx)).await;
}

#[tokio::test]
async fn streams_with_and_without_early_data() {
    let cases = [
        (serde_json::json!({"type": "ws", "path": "/p"}), false, ""),
        (
            serde_json::json!({"type": "ws", "path": "/p", "max_early_data": 2048}),
            true,
            "",
        ),
        (
            serde_json::json!({"type": "ws", "path": "/p", "max_early_data": 2048, "early_data_header_name": "Sec-WebSocket-Protocol"}),
            true,
            "Sec-WebSocket-Protocol",
        ),
    ];
    for (transport, early, header) in cases {
        for chopped in [false, true] {
            let mut options = server_options("/p");
            options.early_data = early;
            options.early_data_header_name = header.into();
            let Pair { mut client, server } = pair(transport.clone(), options, chopped).await;
            let size = if chopped { 30_000 } else { 3 << 20 };
            let data = pattern(size, 3);
            // The server reads everything, then sends it back; the client
            // writes everything before reading (past what is held for the
            // answer, so the send half reads the answer itself).
            tokio::spawn(async move {
                let accepted = server.await.unwrap().unwrap();
                if early {
                    let has_header = accepted
                        .headers
                        .iter()
                        .any(|(n, _)| n.eq_ignore_ascii_case("Sec-WebSocket-Protocol"));
                    assert_eq!(has_header, !header.is_empty());
                    assert_eq!(accepted.target.len() > 2, header.is_empty());
                }
                let mut stream = accepted.stream;
                let got = recv_exact(&mut stream.recv, size).await.unwrap();
                send_all(&mut stream.send, &got).await.unwrap();
                echo(stream).await;
            });
            send_all(&mut client.send, &data).await.unwrap();
            assert_eq!(recv_exact(&mut client.recv, size).await.unwrap(), data);
            // Closing ends both directions.
            poll_fn(|cx| client.send.as_mut().poll_close(cx))
                .await
                .unwrap();
            assert_eq!(recv_end(&mut client.recv).await.unwrap(), b"");
        }
    }
}

#[tokio::test]
async fn early_data_waits_for_a_reader() {
    // The server speaks first: the request goes out alone after 20 ms.
    let mut options = server_options("/p");
    options.early_data = true;
    let Pair { mut client, server } = pair(
        serde_json::json!({"type": "ws", "path": "/p", "max_early_data": 64}),
        options,
        false,
    )
    .await;
    tokio::spawn(async move {
        let mut accepted = server.await.unwrap().unwrap();
        send_all(&mut accepted.stream.send, b"220 hello")
            .await
            .unwrap();
        echo(accepted.stream).await;
    });
    let banner = timeout(Duration::from_secs(2), recv_exact(&mut client.recv, 9))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(banner, b"220 hello");
    send_all(&mut client.send, b"more").await.unwrap();
    assert_eq!(recv_exact(&mut client.recv, 4).await.unwrap(), b"more");
}

/// A raw server end: reads the request and answers with `response`.
async fn raw_server(peer: &mut DuplexStream, response: &str) -> String {
    let mut request = Vec::new();
    while !request.ends_with(b"\r\n\r\n") {
        request.push(peer.read_u8().await.unwrap());
    }
    peer.write_all(response.as_bytes()).await.unwrap();
    String::from_utf8(request).unwrap()
}

fn accept_response(request: &str) -> String {
    let key = request
        .lines()
        .find_map(|l| l.strip_prefix("Sec-WebSocket-Key: "))
        .unwrap();
    format!(
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {}\r\n\r\n",
        super::accept(key)
    )
}

#[tokio::test]
async fn answers_pings_while_idle_and_closes() {
    let (a, mut peer) = tokio::io::duplex(1 << 20);
    let layer = ws_layer(serde_json::json!({"type": "ws"}), false);
    let task = tokio::spawn(async move { layer.wrap(carrier(duplex(a, false))).await });
    let mut request = Vec::new();
    while !request.ends_with(b"\r\n\r\n") {
        request.push(peer.read_u8().await.unwrap());
    }
    let request = String::from_utf8(request).unwrap();
    peer.write_all(accept_response(&request).as_bytes())
        .await
        .unwrap();
    let mut client = task.await.unwrap().unwrap().stream;
    // A ping, then data; the client only reads.
    peer.write_all(&[0x89, 0x02, b'h', b'i', 0x82, 0x01, b'x'])
        .await
        .unwrap();
    assert_eq!(recv_exact(&mut client.recv, 1).await.unwrap(), b"x");
    let mut pong = [0; 8];
    peer.read_exact(&mut pong).await.unwrap();
    assert_eq!(pong[..2], [0x8a, 0x82], "a masked pong");
    let mask = [pong[2], pong[3], pong[4], pong[5]];
    assert_eq!([pong[6] ^ mask[0], pong[7] ^ mask[1]], *b"hi");
    // The server closes: the client answers and ends.
    peer.write_all(&[0x88, 0x02, 0x03, 0xe8]).await.unwrap();
    assert!(
        poll_fn(|cx| client.recv.as_mut().poll_recv(cx))
            .await
            .unwrap()
            .is_none()
    );
    let mut close = [0; 8];
    peer.read_exact(&mut close).await.unwrap();
    assert_eq!(close[..2], [0x88, 0x82]);
    // Writing after the close fails.
    assert!(
        poll_fn(|cx| client.send.as_mut().poll_ready(cx))
            .await
            .is_err()
    );
}

/// A peer that asks and does not take the answers is not read any further.
#[tokio::test]
async fn pings_wait_for_their_answers() {
    let (a, peer) = tokio::io::duplex(1 << 20);
    let mut client = conn::open(duplex(a, false), conn::Role::Client, None, pool());
    let reading = tokio::spawn(async move { recv_end(&mut client.recv).await });
    let (mut answers, mut out) = tokio::io::split(peer);
    let pings = [&[0x89, 100][..], &[7; 100]].concat().repeat(50_000);
    let mut asking = std::pin::pin!(out.write_all(&pings));
    assert!(
        timeout(Duration::from_millis(500), &mut asking)
            .await
            .is_err()
    );
    // Each answer has a mask, too.
    let mut got = vec![0; 106 * 50_000];
    let (asked, answered) = tokio::join!(asking, answers.read_exact(&mut got));
    asked.unwrap();
    answered.unwrap();
    assert!(!reading.is_finished());
}

#[tokio::test]
async fn refusals() {
    let cases = [
        ("HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n", "404"),
        (
            "HTTP/1.1 101 OK\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: bad\r\n\r\n",
            "Accept",
        ),
    ];
    for (response, expect) in cases {
        let (a, mut peer) = tokio::io::duplex(1 << 20);
        let layer = ws_layer(serde_json::json!({"type": "ws"}), false);
        let task = tokio::spawn(async move { layer.wrap(carrier(duplex(a, false))).await });
        raw_server(&mut peer, response).await;
        let error = task.await.unwrap().unwrap_err();
        assert_eq!(
            error.kind,
            rivulet_core::error::FlowErrorKind::Refused,
            "{error}"
        );
        assert!(error.to_string().contains(expect), "{error}");
    }
    // A server that accepts compression is refused, early data or not.
    let mut options = server_options("/");
    options.accept_extensions = true;
    let (a, b) = tokio::io::duplex(1 << 20);
    tokio::spawn(async move { accept(duplex(b, false), &options).await });
    let layer = ws_layer(serde_json::json!({"type": "ws"}), false);
    let error = layer.wrap(carrier(duplex(a, false))).await.unwrap_err();
    assert!(error.to_string().contains("extension"), "{error}");
    let mut options = server_options("/");
    options.accept_extensions = true;
    options.early_data = true;
    let (a, b) = tokio::io::duplex(1 << 20);
    tokio::spawn(async move { accept(duplex(b, false), &options).await });
    let layer = ws_layer(
        serde_json::json!({"type": "ws", "max_early_data": 8}),
        false,
    );
    let mut client = layer.wrap(carrier(duplex(a, false))).await.unwrap().stream;
    let _ = send_all(&mut client.send, b"hello").await;
    let error = poll_fn(|cx| client.recv.as_mut().poll_recv(cx))
        .await
        .unwrap_err();
    assert!(is_rejection(&error), "{error}");
}

fn upgrade_layer(value: serde_json::Value, secure: bool) -> HttpUpgradeLayer {
    let Transport::HttpUpgrade(u) = settings(value) else {
        panic!("not httpupgrade")
    };
    HttpUpgradeLayer::new(&u, "example.com", 443, secure, pool())
}

#[tokio::test]
async fn http_upgrade() {
    for (key, refuse) in [(false, true), (true, false), (true, true)] {
        let (a, b) = tokio::io::duplex(1 << 20);
        let options = httpupgrade::ServerOptions {
            pool: pool(),
            path: "/up".into(),
            refuse_key: refuse,
        };
        let server =
            tokio::spawn(async move { httpupgrade::accept(duplex(b, true), &options).await });
        let layer = upgrade_layer(
            serde_json::json!({"type": "httpupgrade", "path": "/up", "websocket_key": key}),
            true,
        );
        let result = layer.wrap(carrier(duplex(a, true))).await;
        if key && refuse {
            // sing-box's server turns a request with a key down.
            let error = result.unwrap_err();
            assert!(error.to_string().contains("404"), "{error}");
            continue;
        }
        let mut client = result.unwrap().stream;
        let (headers, mut stream) = server.await.unwrap().unwrap();
        let names: Vec<&str> = headers.iter().map(|(n, _)| n.as_str()).collect();
        let mut want = vec![
            "Host",
            "Connection",
            "Pragma",
            "Cache-Control",
            "User-Agent",
            "Upgrade",
            "Origin",
        ];
        if key {
            want.push("Sec-WebSocket-Version");
        }
        want.extend(["Accept-Encoding", "Accept-Language"]);
        if key {
            want.push("Sec-WebSocket-Key");
        }
        assert_eq!(names, want);
        // Raw bytes both ways, and the half-close of the stream below.
        send_all(&mut client.send, b"ping").await.unwrap();
        poll_fn(|cx| client.send.as_mut().poll_close(cx))
            .await
            .unwrap();
        assert_eq!(recv_end(&mut stream.recv).await.unwrap(), b"ping");
        send_all(&mut stream.send, b"pong").await.unwrap();
        poll_fn(|cx| stream.send.as_mut().poll_close(cx))
            .await
            .unwrap();
        assert_eq!(recv_end(&mut client.recv).await.unwrap(), b"pong");
    }
    let _ = HttpUpgrade {
        host: String::new(),
        path: "/".into(),
        headers: Default::default(),
        websocket_key: false,
        ignored_headers: Vec::new(),
    };
}
