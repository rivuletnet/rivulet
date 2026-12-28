//! Scripted record boundaries and deliberately invalid VLESS requests on loopback.
use super::*;
use rivulet_transport::muxcool::{self, Metadata};
use std::{
    io,
    pin::Pin,
    task::{Context, Poll},
};
use tokio::{
    io::ReadBuf,
    net::tcp::{OwnedReadHalf, OwnedWriteHalf},
};

const UUID: [u8; 16] = [0, 0, 0, 0, 0, 0, 0x40, 0, 0x80, 0, 0, 0, 0, 0, 0, 1];

fn request(flow: &str, command: u8, target: SocketAddr) -> Vec<u8> {
    let mut request = vec![0];
    request.extend(UUID);
    request.extend([2 + flow.len() as u8, 10, flow.len() as u8]);
    request.extend(flow.as_bytes());
    request.push(command);
    if command != 3 {
        request.extend(target.port().to_be_bytes());
        if let std::net::IpAddr::V4(ip) = target.ip() {
            request.push(1);
            request.extend(ip.octets());
        } else {
            panic!("IPv4 fixture");
        }
    }
    request
}

fn frame(output: &mut Vec<u8>, marker: Option<[u8; 16]>, command: u8, data: &[u8], pad: u16) {
    if let Some(marker) = marker {
        output.extend(marker);
    }
    output.push(command);
    output.extend((data.len() as u16).to_be_bytes());
    output.extend(pad.to_be_bytes());
    output.extend(data);
    output.resize(output.len() + usize::from(pad), 0);
}

pub(super) async fn rejections(dir: &Path, port: u16) -> Result<()> {
    let tls = ClientConfig::builder(ChromeProfile::v154())
        .root_store(RootStore::from_pem(&fs::read(dir.join("ca.pem"))?)?)
        .build()?;
    let target = TcpListener::bind(LOOPBACK).await?;
    let address = target.local_addr()?;
    let name = ServerName::Dns(fixture::SERVER_NAME.into());
    let mut mux = [0; muxcool::MAX_HEADER];
    let n = muxcool::encode_header(
        &Metadata {
            session: 0,
            status: muxcool::Status::New,
            option: muxcool::OPTION_DATA,
            target: Some((muxcool::Network::Tcp, Target::Socket(address))),
            global_id: None,
        },
        3,
        &mut mux,
    );
    for (flow, command, body) in [
        ("unsupported-flow", 1, b"bad".to_vec()),
        (FLOW, 2, b"bad".to_vec()),
        (FLOW, 3, [&mux[..n], b"bad"].concat()),
    ] {
        let mut client = tls
            .connect(&name, TcpStream::connect(("127.0.0.1", port)).await?)
            .await?;
        let mut wire = request(flow, command, address);
        frame(&mut wire, Some(UUID), 0, &body, 0);
        client.write_all(&wire).await?;
        client.flush().await?;
        tokio::select! {
            incoming = target.accept() => {
                let _ = incoming?;
                return Err(format!("Xray forwarded forbidden flow={flow} command={command}").into());
            }
            // A Mux rejection can follow the VLESS response header.
            result = async {
                let mut response = Vec::new();
                let _ = client.read_to_end(&mut response).await;
            } => result,
        }
    }
    let log = fs::read_to_string(dir.join("server.log"))?;
    for message in [
        "unknown request flow",
        "doesn't support UDP",
        "unexpected network TCP",
    ] {
        if !log.contains(message) {
            return Err(format!("missing Xray rejection {message:?}").into());
        }
    }
    Ok(())
}

struct ScriptIo {
    recv: OwnedReadHalf,
    send: Arc<Mutex<ScriptWrite>>,
}
struct ScriptWrite {
    socket: OwnedWriteHalf,
    gathered: Option<Vec<u8>>,
}
impl AsyncRead for ScriptIo {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.recv).poll_read(cx, buf)
    }
}
impl AsyncWrite for ScriptIo {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        let mut send = self.send.lock().unwrap();
        if let Some(buf) = &mut send.gathered {
            buf.extend_from_slice(data);
            Poll::Ready(Ok(data.len()))
        } else {
            Pin::new(&mut send.socket).poll_write(cx, data)
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let mut send = self.send.lock().unwrap();
        Pin::new(&mut send.socket).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let mut send = self.send.lock().unwrap();
        Pin::new(&mut send.socket).poll_shutdown(cx)
    }
}

pub(super) async fn fragmented_reply(dir: &Path) -> Result<()> {
    let server = trust::server(dir)?;
    let listener = TcpListener::bind(LOOPBACK).await?;
    let address = Target::Socket("127.0.0.1:443".parse()?);
    let pool = BufPool::new(2 << 20);
    let dialer = vless::build(
        listener.local_addr()?.port(),
        json!({"tls": client_tls(dir), "flow": FLOW}),
        &pool,
    )?;
    let flow = vless::flow(Network::Tcp, SOURCE.parse()?, address.clone());
    let target = address;
    let client = async {
        let mut client = compat::into_tokio(dialer.connect(&flow, &target).await?, pool);
        read_exact(&mut client, b"firstlastplaintext").await?;
        read_exact(&mut client, b"\x17\x03\x03").await?;
        read_exact(&mut client, b"\0\x05inner").await?;
        let mut extra = Vec::new();
        client.read_to_end(&mut extra).await?;
        if !extra.is_empty() {
            return Err("bytes were duplicated after the Vision handoff".into());
        }
        Ok::<(), Box<dyn std::error::Error>>(())
    };
    let peer = async {
        let socket = listener.accept().await?.0;
        socket.set_nodelay(true)?;
        let (recv, socket) = socket.into_split();
        let send = Arc::new(Mutex::new(ScriptWrite {
            socket,
            gathered: None,
        }));
        let mut tls = server
            .accept(ScriptIo {
                recv,
                send: send.clone(),
            })
            .await?;
        let header = request(FLOW, 1, "127.0.0.1:443".parse()?);
        read_exact(&mut tls, &header).await?;
        let mut first = [0; 21];
        tls.read_exact(&mut first).await?;
        let padding = usize::from(u16::from_be_bytes([first[19], first[20]]));
        if first[..16] != UUID || first[16..19] != [0; 3] || !(900..=1399).contains(&padding) {
            return Err("the initial Vision frame was not empty with long padding".into());
        }
        read_exact(&mut tls, &vec![0; padding]).await?;

        let mut start = vec![0, 2, 4, 3]; // VLESS reply with two addons bytes.
        frame(&mut start, Some(UUID), 0, b"first", 9);
        for chunk in start.chunks(3) {
            tls.write_all(chunk).await?;
        }
        let mut last = Vec::new();
        frame(&mut last, None, 2, b"last", 9);
        for chunk in last[..last.len() - 2].chunks(3) {
            tls.write_all(chunk).await?;
        }
        // Send the last encrypted record and the first three raw bytes
        // in one underlying write, with some application data left inside
        // that encrypted record after the last Vision padding.
        send.lock().unwrap().gathered = Some(Vec::new());
        tls.write_all(&[&last[last.len() - 2..], b"plaintext"].concat())
            .await?;
        tls.flush().await?;
        let mut combined = send.lock().unwrap().gathered.take().unwrap();
        combined.extend(b"\x17\x03\x03");
        let mut raw = tls_io(send);
        raw.write_all(&combined).await?;
        sleep(Duration::from_millis(15)).await;
        raw.write_all(b"\0\x05inner").await?;
        raw.shutdown().await?;
        Ok::<(), Box<dyn std::error::Error>>(())
    };
    tokio::try_join!(client, peer)?;
    Ok(())
}

fn tls_io(send: Arc<Mutex<ScriptWrite>>) -> impl AsyncWrite + Unpin {
    struct Raw(Arc<Mutex<ScriptWrite>>);
    impl AsyncWrite for Raw {
        fn poll_write(
            self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            data: &[u8],
        ) -> Poll<io::Result<usize>> {
            Pin::new(&mut self.0.lock().unwrap().socket).poll_write(cx, data)
        }
        fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Pin::new(&mut self.0.lock().unwrap().socket).poll_flush(cx)
        }
        fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Pin::new(&mut self.0.lock().unwrap().socket).poll_shutdown(cx)
        }
    }
    Raw(send)
}
