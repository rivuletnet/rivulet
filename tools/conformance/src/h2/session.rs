use super::{Case, Trace, frame::*};
use crate::Result;
use rivulet_tls::{ServerConfig, TlsStream};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, VecDeque},
    io,
    net::SocketAddr,
    pin::Pin,
    rc::Rc,
    sync::{Arc, Mutex},
    task::{Context, Poll},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf},
    net::TcpStream,
    time::{Instant, sleep_until},
};

/// The TCP stream under TLS, keeping what the client sends until the
/// HTTP/2 preface arrives: on a connection the client drops after TLS, its
/// records show whether anything (an alert, say) followed the handshake.
struct Tap {
    inner: TcpStream,
    seen: Arc<Mutex<Option<Vec<u8>>>>,
}

impl AsyncRead for Tap {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let before = buf.filled().len();
        let polled = Pin::new(&mut self.inner).poll_read(cx, buf);
        if let Some(seen) = self.seen.lock().unwrap().as_mut() {
            seen.extend_from_slice(&buf.filled()[before..]);
        }
        polled
    }
}

impl AsyncWrite for Tap {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(cx, data)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

/// Content type and length of each TLS record in `bytes` after the first
/// (the ClientHello, whose length varies with ECH GREASE).
fn records_after_hello(bytes: &[u8]) -> Vec<[usize; 2]> {
    let mut out = vec![];
    let mut rest = bytes;
    while rest.len() >= 5 {
        let len = usize::from(u16::from_be_bytes([rest[3], rest[4]]));
        out.push([usize::from(rest[0]), len]);
        rest = &rest[(5 + len).min(rest.len())..];
    }
    out.into_iter().skip(1).collect()
}

struct Tunnel {
    echo: TcpStream,
    record: usize,
    fragment: Vec<u8>,
    pending: VecDeque<u8>,
    reply_due: Option<Instant>,
    window: i64,
    fin: bool,
}

// The peer's first eight variant-1 records can straddle DATA frames. Echo only
// the application bytes over TCP, then return them with the same record sizes.
impl Tunnel {
    async fn echo_bytes(&mut self, data: &[u8]) -> Result<Vec<u8>> {
        self.echo.write_all(data).await?;
        let mut echoed = vec![0; data.len()];
        self.echo.read_exact(&mut echoed).await?;
        Ok(echoed)
    }

    async fn consume(&mut self, data: &[u8], padded: bool) -> Result<Value> {
        self.fragment.extend_from_slice(data);
        let mut records = vec![];
        while padded && self.record < 8 {
            if self.fragment.len() < 3 {
                break;
            }
            let n = u16::from_be_bytes([self.fragment[0], self.fragment[1]]) as usize;
            let p = self.fragment[2] as usize;
            let size = 3 + n + p;
            if self.fragment.len() < size {
                break;
            }
            let packet: Vec<_> = self.fragment.drain(..size).collect();
            let echo = self.echo_bytes(&packet[3..3 + n]).await?;
            self.pending.extend(&packet[..3]);
            self.pending.extend(echo);
            self.pending.extend(&packet[3 + n..]);
            self.record += 1;
            records.push(json!({
                "index": self.record, "payload": n, "padding": p,
                "zero": packet[3 + n..].iter().all(|&byte| byte == 0)
            }));
        }
        let mut raw = 0;
        if !padded || self.record == 8 {
            let data = std::mem::take(&mut self.fragment);
            raw = data.len();
            let echo = self.echo_bytes(&data).await?;
            self.pending.extend(echo);
        }
        Ok(json!({"records":records,"raw_bytes":raw,"partial_record_bytes":self.fragment.len()}))
    }
}

struct Session {
    socket: TlsStream<Tap>,
    seen: Arc<Mutex<Option<Vec<u8>>>>,
    connection: u32,
    trace: Rc<Trace>,
    case: Case,
    echo: SocketAddr,
    tunnels: BTreeMap<u32, Tunnel>,
    blocks: HeaderBlocks,
    conn_window: i64,
    initial_window: i64,
    write_closed: bool,
}

impl Session {
    async fn send(&mut self, frame: Frame) -> Result<()> {
        if self.write_closed {
            return Ok(());
        }
        let wire = frame.wire()?;
        if let Err(e) = self.socket.write_all(&wire).await {
            if matches!(
                e.kind(),
                std::io::ErrorKind::BrokenPipe | std::io::ErrorKind::ConnectionReset
            ) {
                // A peer can send DATA/FIN and RST in one read, then close
                // before our FIN. Keep decoding bytes already received.
                self.write_closed = true;
                self.trace.event(
                    self.connection,
                    json!({"event":"write_closed","error":e.to_string()}),
                )?;
                return Ok(());
            }
            return Err(e.into());
        }
        self.trace
            .frame(self.connection, "server", &frame, json!({}))?;
        Ok(())
    }

    async fn flush(&mut self, id: u32) -> Result<()> {
        loop {
            let t = self.tunnels.get_mut(&id).ok_or("missing tunnel")?;
            if t.reply_due.is_some() {
                return Ok(());
            }
            let n = t
                .pending
                .len()
                .min(MAX_FRAME)
                .min(t.window.min(self.conn_window).max(0) as usize);
            let end = t.fin && t.pending.len() == n;
            if n == 0 && !end {
                return Ok(());
            }
            let bytes: Vec<_> = t.pending.drain(..n).collect();
            t.window -= n as i64;
            self.conn_window -= n as i64;
            if end {
                t.fin = false;
            }
            self.send(Frame::new(DATA, u8::from(end), id, bytes))
                .await?;
            if self.case == Case::Goaway && !self.trace.sent_goaway.get() && n > 0 {
                self.send(Frame::new(
                    GOAWAY,
                    0,
                    0,
                    [id.to_be_bytes(), [0; 4]].concat(),
                ))
                .await?;
            }
        }
    }

    async fn replies(&mut self) -> Result<()> {
        let due: Vec<_> = self
            .tunnels
            .iter()
            .filter(|(_, t)| t.reply_due.is_some_and(|d| d <= Instant::now()))
            .map(|(&id, _)| id)
            .collect();
        for id in due {
            self.tunnels.get_mut(&id).unwrap().reply_due = None;
            // HPACK indexed :status 200, then a literal without indexing.
            let mut block = vec![0x88];
            for &(name, value) in self.case.reply() {
                block.extend([0, name.len() as u8]);
                block.extend(name.as_bytes());
                block.push(value.len() as u8);
                block.extend(value.as_bytes());
            }
            self.send(Frame::new(HEADERS, 4, id, block)).await?;
            self.flush(id).await?;
        }
        Ok(())
    }

    async fn inspect(&mut self, f: &Frame) -> Result<Value> {
        let id = f.stream();
        let mut detail = self.blocks.inspect(f)?;
        if f.kind == DATA {
            let t = self.tunnels.get_mut(&id).ok_or("DATA outside tunnel")?;
            detail["naive"] = t.consume(f.parts()?.0, self.case.padded()).await?;
            t.fin |= f.flags & 1 != 0;
        }
        Ok(detail)
    }

    async fn handle(&mut self, f: Frame) -> Result<()> {
        let id = f.stream();
        let detail = match self.inspect(&f).await {
            Ok(detail) => detail,
            Err(error) => {
                self.trace.frame(
                    self.connection,
                    "client",
                    &f,
                    json!({"error":error.to_string()}),
                )?;
                return Err(error);
            }
        };
        self.trace
            .frame(self.connection, "client", &f, detail.clone())?;
        if let Some(headers) = detail["headers"].as_array() {
            if headers.contains(&json!([":method", "GET"])) {
                // Empty root page for the official browser preamble.
                return self.send(Frame::new(HEADERS, 5, id, [0x88])).await;
            }
            if !headers.contains(&json!([":method", "CONNECT"]))
                || !headers.contains(&json!([":authority", self.echo.to_string()]))
            {
                return Err(format!("unexpected request: {headers:?}").into());
            }
            let echo = TcpStream::connect(self.echo).await?;
            echo.set_nodelay(true)?;
            self.tunnels.insert(
                id,
                Tunnel {
                    echo,
                    record: 0,
                    fragment: vec![],
                    pending: VecDeque::new(),
                    reply_due: Some(Instant::now() + Duration::from_millis(100)),
                    window: self.initial_window,
                    fin: false,
                },
            );
        }
        match f.kind {
            SETTINGS if f.flags & 1 == 0 => {
                for s in f.payload.as_chunks::<6>().0 {
                    if s[..2] == [0, 4] {
                        let new = i64::from(word(&s[2..]));
                        for t in self.tunnels.values_mut() {
                            t.window += new - self.initial_window;
                        }
                        self.initial_window = new;
                    }
                }
                self.send(Frame::new(SETTINGS, 1, 0, [])).await?;
            }
            PING if f.flags & 1 == 0 => self.send(Frame::new(PING, 1, 0, f.payload)).await?,
            WINDOW => {
                let inc = i64::from(word(&f.payload) & 0x7fff_ffff);
                if id == 0 {
                    self.conn_window += inc;
                    let ids: Vec<_> = self.tunnels.keys().copied().collect();
                    for id in ids {
                        self.flush(id).await?;
                    }
                } else if let Some(t) = self.tunnels.get_mut(&id) {
                    t.window += inc;
                    self.flush(id).await?;
                }
            }
            DATA => {
                if !f.payload.is_empty() {
                    let inc = (f.payload.len() as u32).to_be_bytes();
                    self.send(Frame::new(WINDOW, 0, 0, inc)).await?;
                    if f.flags & 1 == 0 {
                        self.send(Frame::new(WINDOW, 0, id, inc)).await?;
                    }
                }
                self.flush(id).await?;
            }
            RST => {
                self.tunnels.remove(&id);
            }
            _ => {}
        }
        Ok(())
    }

    async fn run(&mut self) -> Result<()> {
        let mut preface = [0; 24];
        // Chromium may finish a speculative TLS handshake and discard that
        // socket when a competing H2 session wins the pool race.
        if self.socket.read(&mut preface[..1]).await? == 0 {
            let seen = self.seen.lock().unwrap().take().unwrap_or_default();
            self.trace.event(
                self.connection,
                json!({"event":"peer_eof_before_preface",
                    "client_records": records_after_hello(&seen)}),
            )?;
            return Ok(());
        }
        self.socket.read_exact(&mut preface[1..]).await?;
        self.seen.lock().unwrap().take();
        if &preface != b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n" {
            return Err("invalid client preface".into());
        }
        self.trace
            .event(self.connection, json!({"preface_hex":hex::encode(preface)}))?;
        let limit = if self.case == Case::Concurrent {
            2
        } else {
            100
        };
        let mut settings = vec![0, 3, 0, 0, 0, limit];
        if self.case == Case::Bulk {
            settings.extend([0, 4, 8, 0, 0, 0]);
        }
        self.send(Frame::new(SETTINGS, 0, 0, settings)).await?;
        if self.case == Case::Bulk {
            self.send(Frame::new(
                WINDOW,
                0,
                0,
                (0x0800_0000u32 - 65535).to_be_bytes(),
            ))
            .await?;
        }
        if self.case == Case::Single {
            self.send(Frame::new(PING, 0, 0, *b"rivulet!")).await?;
        }
        let mut buf = Vec::with_capacity(MAX_FRAME + 9);
        let mut chunk = [0; 8192];
        loop {
            if buf.len() >= 9 {
                let n = Frame::size(&buf)?;
                if buf.len() >= n {
                    let frame = match Frame::parse(&buf[..n]) {
                        Ok(frame) => frame,
                        Err(error) => {
                            self.trace.event(
                                self.connection,
                                json!({
                                    "direction":"client","wire_hex":hex::encode(&buf[..n]),
                                    "error":error.to_string()
                                }),
                            )?;
                            return Err(error);
                        }
                    };
                    buf.drain(..n);
                    self.handle(frame).await?;
                    continue;
                }
            }
            let deadline = self.tunnels.values().filter_map(|t| t.reply_due).min();
            tokio::select! {
                _ = async { if let Some(due) = deadline { sleep_until(due).await } },
                    if deadline.is_some() => self.replies().await?,
                n = self.socket.read(&mut chunk) => {
                    let n = match n {
                        Ok(n) => n,
                        Err(error) if buf.is_empty() && matches!(
                            error.kind(), std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::BrokenPipe
                        ) => {
                            // Linux can signal the final peer close with ECONNRESET when
                            // our FIN crosses its RST_STREAM and socket teardown.
                            self.trace.event(self.connection,json!({"event":"peer_reset","error":error.to_string()}))?;
                            return Ok(());
                        }
                        Err(error) => return Err(error.into()),
                    };
                    if n == 0 {
                        if !buf.is_empty() {
                            self.trace.event(self.connection, json!({
                                "direction":"client","wire_hex":hex::encode(&buf),"error":"truncated frame"
                            }))?;
                            return Err("truncated final frame".into());
                        }
                        self.trace.event(self.connection,json!({"event":"peer_eof"}))?;
                        return Ok(());
                    }
                    buf.extend_from_slice(&chunk[..n]);
                }
            }
        }
    }
}

pub async fn capture(
    config: ServerConfig,
    tcp: TcpStream,
    connection: u32,
    trace: Rc<Trace>,
    case: Case,
    echo: SocketAddr,
) -> Result<()> {
    tcp.set_nodelay(true)?;
    trace.event(connection, json!({"event":"accepted"}))?;
    let seen = Arc::new(Mutex::new(Some(Vec::new())));
    let socket = config
        .accept(Tap {
            inner: tcp,
            seen: seen.clone(),
        })
        .await?;
    trace.event(connection, json!({"event":"tls_established"}))?;
    if socket.alpn() != Some(b"h2".as_slice()) {
        return Err("expected negotiated h2".into());
    }
    Session {
        socket,
        seen,
        connection,
        trace,
        case,
        echo,
        tunnels: BTreeMap::new(),
        blocks: HeaderBlocks::default(),
        conn_window: 65535,
        initial_window: 65535,
        write_closed: false,
    }
    .run()
    .await
    .map_err(|e| format!("TLS session {connection}: {e}").into())
}

#[cfg(test)]
mod tests {
    use super::records_after_hello;

    #[test]
    fn lists_the_records_after_the_client_hello() {
        let mut wire = vec![22, 3, 1, 0, 2, 1, 1];
        wire.extend([20, 3, 3, 0, 1, 1]);
        wire.extend([23, 3, 3, 0, 3, 9, 9, 9]);
        wire.extend([23, 3, 3, 0, 5, 9]);
        assert_eq!(records_after_hello(&wire), [[20, 1], [23, 3], [23, 5]]);
    }
}
