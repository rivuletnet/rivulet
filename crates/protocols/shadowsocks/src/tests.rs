//! Known answers from shadowsocks-rust (`testdata/shadowsocks-rust.txt`,
//! printed with its `shadowsocks` crate): the
//! TCP request with a fixed salt must come out byte for byte, as must the
//! 2022 AES client packets (the only UDP format without random bytes); the
//! responses and the other packets must open.
use crate::{
    key::{Keys, Method},
    tcp::{Decoder, Encoder},
    udp::{Opener, Sealer, server::open_client},
};
use rivulet_core::{
    addr::{DomainName, Target},
    buf::BufPool,
};

const VECTORS: &str = include_str!("testdata/shadowsocks-rust.txt");

struct Case {
    method: Method,
    password: String,
    lines: Vec<(String, u64, Vec<u8>)>,
}

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

fn cases() -> Vec<Case> {
    let mut cases: Vec<Case> = Vec::new();
    for line in VECTORS.lines().filter(|l| !l.starts_with('#')) {
        let fields: Vec<&str> = line.split(' ').collect();
        match fields[..] {
            ["case", method, password] => cases.push(Case {
                method: method.parse().unwrap(),
                password: password.into(),
                lines: Vec::new(),
            }),
            [kind, time, hex] => cases.last_mut().unwrap().lines.push((
                kind.into(),
                time.parse().unwrap(),
                unhex(hex),
            )),
            _ => panic!("bad vector line {line}"),
        }
    }
    assert_eq!(cases.len(), 8);
    cases
}

fn target() -> Target {
    Target::Domain(DomainName::new("example.com").unwrap(), 443)
}

#[test]
fn shadowsocks_rust_known_answers() {
    let pool = BufPool::new(1 << 20);
    for case in cases() {
        let method = case.method;
        let keys = Keys::new(method, &case.password).unwrap();
        let salt: Vec<u8> = (1..=method.key_len() as u8).collect();
        let what = format!("{method} {}", case.password);
        for (kind, time, bytes) in &case.lines {
            match kind.as_str() {
                "tcp_request" => {
                    let mut enc = Encoder::with_salt(keys.clone(), &target(), &salt);
                    let payload = b"GET / HTTP/1.1\r\n\r\n";
                    let mut wire = vec![0; enc.encoded_len(payload.len(), 0)];
                    enc.encode_into(payload, 0, *time, &mut wire);
                    wire.extend(enc.encode(b"second"));
                    assert_eq!(&wire, bytes, "{what}: request");
                }
                "tcp_response" => {
                    let mut dec = Decoder::new(keys.clone(), &salt);
                    let payloads = dec.decode_all(bytes, *time).unwrap();
                    assert_eq!(
                        payloads,
                        [b"HTTP/1.1 200 OK\r\n\r\n".to_vec(), b"body".to_vec()],
                        "{what}: response"
                    );
                }
                "udp_client" => {
                    if method.has_identities() {
                        let mut sealer = Sealer::new(keys.clone(), 0x0102030405060708);
                        let mut payload = pool.allocate(0, 5, 0);
                        payload.append(b"query");
                        let packet = sealer.seal(&target(), payload, *time, &pool, 0, 0).unwrap();
                        assert_eq!(packet.as_slice(), &bytes[..], "{what}: client packet");
                    }
                    let user = case.password.rsplit(':').next().unwrap();
                    let user = Keys::new(method, user).unwrap();
                    let parts: Vec<&str> = case.password.split(':').collect();
                    let chain: Vec<Vec<u8>> = parts[..parts.len() - 1]
                        .iter()
                        .map(|k| {
                            use base64ct::{Base64, Encoding};
                            Base64::decode_vec(k).unwrap()
                        })
                        .collect();
                    let chain: Vec<&[u8]> = chain.iter().map(Vec::as_slice).collect();
                    let opened = open_client(&user, &chain, bytes).unwrap();
                    assert_eq!(opened.target, target(), "{what}");
                    assert_eq!(opened.payload, b"query", "{what}");
                    if method.is_2022() {
                        assert_eq!(opened.ids, Some((0x0102030405060708, 1)), "{what}");
                    }
                }
                "udp_server" => {
                    let mut opener = Opener::new(keys.clone(), 0x0102030405060708);
                    let mut packet = pool.allocate(0, bytes.len(), 0);
                    packet.append(bytes);
                    let source = opener.open(&mut packet, *time).unwrap();
                    assert_eq!(
                        source,
                        Target::Socket("8.8.8.8:53".parse().unwrap()),
                        "{what}"
                    );
                    assert_eq!(packet.as_slice(), b"answer", "{what}");
                }
                other => panic!("unknown vector {other}"),
            }
        }
    }
}

// ---------------------------------------------------------------------------
// The tunnel halves against an in-process server over an in-memory pipe.

mod tunnel {
    use crate::{
        REQUEST_DELAY,
        key::{Counter, Keys, Method, TAG_LEN, session_aead},
        stream,
        tcp::{LENGTH_BLOCK, unix_now},
    };
    use rivulet_core::{
        addr::{DomainName, Target, wire},
        buf::BufPool,
        compat::{from_tokio, into_tokio},
    };
    use std::{sync::Arc, time::Duration};
    use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, duplex};

    const K16: &str = "AAECAwQFBgcICQoLDA0ODw==";
    const K32: &str = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=";

    fn keys(method: Method) -> Arc<Keys> {
        let password = match (method.is_2022(), method.key_len()) {
            (false, _) => "placeholder-password",
            (true, 16) => K16,
            (true, _) => K32,
        };
        Keys::new(method, password).unwrap()
    }

    /// The server end of one connection.
    struct Server<S> {
        keys: Arc<Keys>,
        io: S,
        opener: Counter,
        sealer: Option<Counter>,
        request_salt: Vec<u8>,
    }

    impl<S: AsyncRead + AsyncWrite + Unpin> Server<S> {
        /// Reads the request header: the target, the padding and the data
        /// it carries.
        async fn accept(keys: Arc<Keys>, mut io: S) -> (Self, Target, usize, Vec<u8>) {
            let method = keys.method();
            let mut salt = vec![0; method.key_len()];
            io.read_exact(&mut salt).await.unwrap();
            let mut opener = Counter::new(session_aead(method, &keys.key, &salt));
            let open = async |io: &mut S, opener: &mut Counter, n: usize| {
                let mut buf = vec![0; n + TAG_LEN];
                io.read_exact(&mut buf).await.unwrap();
                opener.open(&mut buf).unwrap();
                buf.truncate(n);
                buf
            };
            let (body, padding) = if method.is_2022() {
                let fixed = open(&mut io, &mut opener, 11).await;
                assert_eq!(fixed[0], 0);
                let ts = u64::from_be_bytes(fixed[1..9].try_into().unwrap());
                assert!(ts.abs_diff(unix_now()) <= 1);
                let n = usize::from(u16::from_be_bytes([fixed[9], fixed[10]]));
                let var = open(&mut io, &mut opener, n).await;
                let (_, a) = wire::decode(wire::SOCKS, &var).unwrap();
                let padding = usize::from(u16::from_be_bytes([var[a], var[a + 1]]));
                let mut body = var[..a].to_vec();
                body.extend(&var[a + 2 + padding..]);
                (body, padding)
            } else {
                let len = open(&mut io, &mut opener, 2).await;
                let n = usize::from(u16::from_be_bytes([len[0], len[1]]));
                (open(&mut io, &mut opener, n).await, 0)
            };
            let (target, a) = wire::decode(wire::SOCKS, &body).unwrap();
            let server = Self {
                keys,
                io,
                opener,
                sealer: None,
                request_salt: salt,
            };
            (server, target, padding, body[a..].to_vec())
        }

        /// The next chunk's data, or `None` at the client's end.
        async fn read(&mut self) -> Option<Vec<u8>> {
            let mut block = [0u8; LENGTH_BLOCK];
            if self.io.read_exact(&mut block).await.is_err() {
                return None;
            }
            self.opener.open(&mut block).unwrap();
            let n = usize::from(u16::from_be_bytes([block[0], block[1]]));
            let mut buf = vec![0; n + TAG_LEN];
            self.io.read_exact(&mut buf).await.unwrap();
            self.opener.open(&mut buf).unwrap();
            buf.truncate(n);
            Some(buf)
        }

        fn chunk(sealer: &mut Counter, out: &mut Vec<u8>, data: &[u8]) {
            let mut block = (data.len() as u16).to_be_bytes().to_vec();
            block.resize(LENGTH_BLOCK, 0);
            sealer.seal(&mut block);
            out.extend(block);
            let mut body = data.to_vec();
            body.resize(data.len() + TAG_LEN, 0);
            sealer.seal(&mut body);
            out.extend(body);
        }

        async fn write(&mut self, data: &[u8]) {
            let method = self.keys.method();
            let mut out = Vec::new();
            let sealer = match &mut self.sealer {
                Some(sealer) => {
                    Self::chunk(sealer, &mut out, data);
                    None
                }
                None => {
                    let salt = vec![0x42; method.key_len()];
                    out.extend(&salt);
                    let mut sealer = Counter::new(session_aead(method, &self.keys.key, &salt));
                    if method.is_2022() {
                        let mut header = vec![1];
                        header.extend(unix_now().to_be_bytes());
                        header.extend(&self.request_salt);
                        header.extend((data.len() as u16).to_be_bytes());
                        header.resize(header.len() + TAG_LEN, 0);
                        sealer.seal(&mut header);
                        out.extend(header);
                        let mut body = data.to_vec();
                        body.resize(data.len() + TAG_LEN, 0);
                        sealer.seal(&mut body);
                        out.extend(body);
                    } else {
                        Self::chunk(&mut sealer, &mut out, data);
                    }
                    Some(sealer)
                }
            };
            if sealer.is_some() {
                self.sealer = sealer;
            }
            self.io.write_all(&out).await.unwrap();
        }
    }

    fn target() -> Target {
        Target::Domain(DomainName::new("example.com").unwrap(), 443)
    }

    fn pattern(len: usize) -> Vec<u8> {
        (0..len).map(|i| (i * 7 + i / 251) as u8).collect()
    }

    #[tokio::test]
    async fn echo_in_both_directions_with_half_close() {
        let pool = BufPool::new(64 << 20);
        for method in Method::ALL {
            let keys = keys(method);
            let (client, server) = duplex(1 << 16);
            let tunnel = stream::open(
                from_tokio(client, pool.clone()),
                keys.clone(),
                &target(),
                pool.clone(),
            );
            let server = tokio::spawn(async move {
                let (mut server, target, padding, first) = Server::accept(keys, server).await;
                assert_eq!(padding, 0);
                let mut got = first;
                while let Some(data) = server.read().await {
                    got.extend(&data);
                }
                // Echo everything after the client's end, in two pieces.
                let (a, b) = got.split_at(got.len() / 3);
                server.write(&a[..1000]).await;
                server.write(&[]).await;
                for piece in a[1000..].chunks(0x3fff).chain(b.chunks(0x3fff)) {
                    server.write(piece).await;
                }
                server.io.shutdown().await.unwrap();
                (target, got.len())
            });
            let data = pattern(300_000);
            let mut io = into_tokio(tunnel, pool.clone());
            io.write_all(&data).await.unwrap();
            io.shutdown().await.unwrap();
            let mut back = Vec::new();
            if let Err(e) = io.read_to_end(&mut back).await {
                panic!("{method}: {e} after {} bytes", back.len());
            }
            assert!(back == data, "{method}: echoed bytes differ");
            assert_eq!(server.await.unwrap(), (target(), data.len()));
        }
    }

    #[tokio::test]
    async fn a_server_that_speaks_first_gets_the_request_alone() {
        let pool = BufPool::new(1 << 20);
        for method in [Method::Blake3Aes128Gcm, Method::Aes256Gcm] {
            let keys = keys(method);
            let (client, server) = duplex(1 << 16);
            let tunnel = stream::open(
                from_tokio(client, pool.clone()),
                keys.clone(),
                &target(),
                pool.clone(),
            );
            let start = tokio::time::Instant::now();
            let server = tokio::spawn(async move {
                let (mut server, _, padding, first) = Server::accept(keys, server).await;
                assert!(first.is_empty());
                if method.is_2022() {
                    assert!((1..=900).contains(&padding));
                }
                server.write(b"220 hello").await;
                server.read().await
            });
            let mut io = into_tokio(tunnel, pool.clone());
            let mut greeting = [0; 9];
            io.read_exact(&mut greeting).await.unwrap();
            assert_eq!(&greeting, b"220 hello");
            assert!(start.elapsed() >= REQUEST_DELAY);
            io.write_all(b"QUIT").await.unwrap();
            io.flush().await.unwrap();
            assert_eq!(server.await.unwrap().as_deref(), Some(&b"QUIT"[..]));
        }
    }

    #[tokio::test]
    async fn closing_before_writing_sends_the_request() {
        let pool = BufPool::new(1 << 20);
        let keys = keys(Method::Blake3ChaCha20Poly1305);
        let (client, server) = duplex(1 << 16);
        let tunnel = stream::open(
            from_tokio(client, pool.clone()),
            keys.clone(),
            &target(),
            pool.clone(),
        );
        let server = tokio::spawn(async move {
            let (mut server, target, _, first) = Server::accept(keys, server).await;
            (target, first, server.read().await)
        });
        let mut io = into_tokio(tunnel, pool);
        io.shutdown().await.unwrap();
        assert_eq!(server.await.unwrap(), (target(), Vec::new(), None));
    }

    #[tokio::test]
    async fn truncated_and_forged_responses_are_errors() {
        let pool = BufPool::new(1 << 20);
        for method in [Method::Blake3Aes256Gcm, Method::ChaCha20Poly1305] {
            for forge in [false, true] {
                let keys = keys(method);
                let (client, server) = duplex(1 << 16);
                let tunnel = stream::open(
                    from_tokio(client, pool.clone()),
                    keys.clone(),
                    &target(),
                    pool.clone(),
                );
                let server = tokio::spawn(async move {
                    let (mut server, ..) = Server::accept(keys, server).await;
                    if forge {
                        // Another request's response (a replay) or garbage.
                        server.request_salt = vec![0; server.request_salt.len()];
                        server.write(b"data").await;
                        if !method.is_2022() {
                            server.io.write_all(&[0; 40]).await.unwrap();
                        }
                    } else {
                        server.write(b"data").await;
                        server.io.write_all(&[1, 2, 3]).await.unwrap();
                    }
                    server.io.shutdown().await.unwrap();
                    // Keep the pipe open until the client is done.
                    tokio::time::sleep(Duration::from_secs(1)).await;
                });
                let mut io = into_tokio(tunnel, pool.clone());
                io.write_all(b"hi").await.unwrap();
                io.flush().await.unwrap();
                let mut back = Vec::new();
                let e = io.read_to_end(&mut back).await.unwrap_err();
                let want = if forge {
                    std::io::ErrorKind::InvalidData
                } else {
                    std::io::ErrorKind::ConnectionReset
                };
                assert_eq!(e.kind(), want, "{method} forge={forge}: {e}");
                server.abort();
            }
        }
    }

    /// A response under another key fails as a wrong password
    /// ([`FlowErrorKind::Auth`]); tampering after that is a protocol error.
    #[tokio::test]
    async fn a_wrong_key_is_an_auth_error() {
        use rivulet_core::error::{FlowError, FlowErrorKind};
        let pool = BufPool::new(1 << 20);
        for method in [Method::Blake3Aes128Gcm, Method::Aes128Gcm] {
            for tamper in [false, true] {
                let keys = keys(method);
                let (client, server) = duplex(1 << 16);
                let tunnel = stream::open(
                    from_tokio(client, pool.clone()),
                    keys.clone(),
                    &target(),
                    pool.clone(),
                );
                let server = tokio::spawn(async move {
                    let (mut server, ..) = Server::accept(keys, server).await;
                    if tamper {
                        server.write(b"fine").await;
                        server.io.write_all(&[7; 40]).await.unwrap();
                    } else {
                        let password = if method.is_2022() {
                            "EBESExQVFhcYGRobHB0eHw=="
                        } else {
                            "another-password"
                        };
                        server.keys = Keys::new(method, password).unwrap();
                        server.write(b"data").await;
                    }
                    tokio::time::sleep(Duration::from_secs(1)).await;
                });
                let mut io = into_tokio(tunnel, pool.clone());
                io.write_all(b"hi").await.unwrap();
                io.flush().await.unwrap();
                let mut back = Vec::new();
                let e = io.read_to_end(&mut back).await.unwrap_err();
                let kind = e
                    .get_ref()
                    .and_then(|e| e.downcast_ref::<FlowError>())
                    .map(|e| e.kind);
                let want = if tamper {
                    None
                } else {
                    Some(FlowErrorKind::Auth)
                };
                assert_eq!(kind, want, "{method} tamper={tamper}: {e}");
                server.abort();
            }
        }
    }

    /// Over a real loopback socket the tunnel reads the socket itself; the
    /// server's chunks of every size, across many reads, come out intact,
    /// and a connection cut inside a chunk is an error.
    #[tokio::test]
    async fn direct_reads_from_a_kernel_socket() {
        use rivulet_core::{
            addr::DomainName,
            cancel::CancellationToken,
            component::{BoxFuture, Dialer, ResolveStrategy, Resolver},
            error::{FlowError, FlowErrorKind},
            flow::{FlowContext, Network},
            generation::Generation,
            tag::Tag,
        };
        use rivulet_transport::{DialOptions, SystemDialer};
        use std::net::{IpAddr, SocketAddr};
        struct NoResolver;
        impl Resolver for NoResolver {
            fn resolve<'a>(
                &'a self,
                _: &'a DomainName,
                _: ResolveStrategy,
            ) -> BoxFuture<'a, Result<Vec<IpAddr>, FlowError>> {
                Box::pin(async { Err(FlowError::new(FlowErrorKind::Dns, "none")) })
            }
        }
        let pool = BufPool::new(64 << 20);
        let dialer = SystemDialer::new(
            Arc::new(NoResolver),
            pool.clone(),
            CancellationToken::new(),
            DialOptions::default(),
        );
        let ctx = FlowContext::new(
            Network::Tcp,
            Tag::new("test").unwrap(),
            SocketAddr::from(([127, 0, 0, 1], 0)),
            Target::Socket(SocketAddr::from(([127, 0, 0, 1], 0))),
            Generation::default(),
        );
        for (method, cut) in [
            (Method::Blake3Aes128Gcm, false),
            (Method::Aes256Gcm, false),
            (Method::Blake3ChaCha20Poly1305, true),
        ] {
            let keys = keys(method);
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let server_keys = keys.clone();
            let server = tokio::spawn(async move {
                let (socket, _) = listener.accept().await.unwrap();
                let (mut server, ..) = Server::accept(server_keys, socket).await;
                let max = method.max_chunk();
                let mut sent = Vec::new();
                for (i, len) in [1, max, 3, max, max - 1, 70_000 % max, max, 17]
                    .into_iter()
                    .cycle()
                    .take(64)
                    .enumerate()
                {
                    let data = pattern(len + i);
                    server.write(&data[..len]).await;
                    sent.extend_from_slice(&data[..len]);
                }
                if cut {
                    server.io.write_all(&[9; 10]).await.unwrap();
                }
                server.io.shutdown().await.unwrap();
                sent
            });
            let lower = dialer.connect(&ctx, &Target::Socket(addr)).await.unwrap();
            assert!(lower.recv.raw_socket().is_some());
            let tunnel = stream::open(lower, keys, &target(), pool.clone());
            let mut io = into_tokio(tunnel, pool.clone());
            io.write_all(b"go").await.unwrap();
            io.flush().await.unwrap();
            let mut back = Vec::new();
            let result = io.read_to_end(&mut back).await;
            let sent = server.await.unwrap();
            if cut {
                assert_eq!(
                    result.unwrap_err().kind(),
                    std::io::ErrorKind::ConnectionReset
                );
                assert!(sent.starts_with(&back));
            } else {
                result.unwrap();
                assert!(
                    back == sent,
                    "{method}: {} of {} bytes",
                    back.len(),
                    sent.len()
                );
            }
        }
    }
}
