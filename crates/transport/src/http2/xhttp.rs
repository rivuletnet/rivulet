//! XHTTP request layouts from XTLS/Xray-core discussion 4113. Routing
//! suffixes precede the configured query. All requests use the same h2
//! session and authority. The server pairs split streams by session id.
use super::{
    Connection, Endpoint, Xhttp,
    body::{Chunk, Incoming, Outgoing, check_status, h2_io},
    extra_headers,
};
use crate::settings::transport::XhttpMode;
use h2::{Reason, client::SendRequest};
use rivulet_core::{
    buf::{AllocHint, Buf},
    component::BoxFuture,
    stream::{Duplex, RecvStream, SendStream},
};
use rivulet_tls::crypto::{random, random_u64};
use std::{
    io,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll, ready},
};
use tokio::sync::oneshot;

pub(super) fn resolve(x: &Xhttp, secure: bool, reality: bool) -> Xhttp {
    let mut x = x.clone();
    if x.mode == XhttpMode::Auto {
        x.mode = if reality {
            XhttpMode::StreamOne
        } else if secure {
            XhttpMode::StreamUp
        } else {
            XhttpMode::PacketUp
        };
    }
    x
}

fn session_id() -> String {
    let mut id = [0u8; 16];
    random(&mut id);
    id[6] = (id[6] & 0xf) | 0x40;
    id[8] = (id[8] & 0x3f) | 0x80;
    let id = hex::encode(id);
    format!(
        "{}-{}-{}-{}-{}",
        &id[..8],
        &id[8..12],
        &id[12..16],
        &id[16..20],
        &id[20..]
    )
}

fn path(base: &str, suffix: &str) -> String {
    let (path, query) = base.split_at(base.find('?').unwrap_or(base.len()));
    format!(
        "{path}{}{suffix}{query}",
        if path.ends_with('/') { "" } else { "/" }
    )
}

fn request(ep: &Endpoint, x: &Xhttp, method: &str, suffix: &str) -> http::request::Builder {
    let uri = path(&x.path, suffix);
    let req = ep.request(method, &x.host, &uri);
    let mut req = extra_headers(req, &x.headers);
    if let Some(url) = req.uri_ref() {
        let padding = "X".repeat(100 + (random_u64() % 901) as usize);
        let referer = format!(
            "{url}{}x_padding={padding}",
            if url.query().is_some() { "&" } else { "?" }
        );
        req = req.header("referer", referer);
    }
    if method == "POST" && x.mode != XhttpMode::PacketUp && !x.no_grpc_header {
        req = req.header("content-type", "application/grpc");
    }
    req
}

impl Connection {
    pub(super) async fn xhttp(&self, x: &Xhttp) -> io::Result<Duplex> {
        let ep = &self.endpoint;
        if x.mode == XhttpMode::StreamOne {
            let (head, send) = self.start(request(ep, x, "POST", ""), false).await?;
            return Ok(Duplex {
                recv: Box::pin(Incoming::new(self, head, false, None)),
                send: Box::pin(Outgoing::new(self, send, false)),
            });
        }
        let id = session_id();
        let (head, download) = self.start(request(ep, x, "GET", &id), true).await?;
        if x.mode == XhttpMode::StreamUp {
            let (upload, send) = self.start(request(ep, x, "POST", &id), false).await?;
            return Ok(Duplex {
                recv: Box::pin(Incoming::new(self, head, false, Some(upload))),
                send: Box::pin(Outgoing::new(self, send, false)),
            });
        }
        let (finish, finished) = oneshot::channel();
        Ok(Duplex {
            recv: Box::pin(Download {
                incoming: Incoming::new(self, head, false, None),
                finished,
            }),
            send: Box::pin(Packets {
                endpoint: ep.clone(),
                tx: self.tx.clone(),
                id,
                sequence: 0,
                pending: None,
                finish: Some(finish),
                download,
            }),
        })
    }
}

// Packet-up has no FIN packet. Closing the sending half terminates the
// paired GET, even if the reader is asleep. Only a local close is EOF.
struct Download {
    incoming: Incoming,
    finished: oneshot::Receiver<()>,
}

impl RecvStream for Download {
    fn poll_recv(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<Option<Buf>>> {
        let this = self.get_mut();
        if this.finished.is_terminated() || Pin::new(&mut this.finished).poll(cx).is_ready() {
            return Poll::Ready(Ok(None));
        }
        let result = Pin::new(&mut this.incoming).poll_recv(cx);
        if matches!(result, Poll::Ready(Err(_))) && this.finished.try_recv().is_ok() {
            return Poll::Ready(Ok(None));
        }
        result
    }

    fn set_alloc_hint(self: Pin<&mut Self>, hint: AllocHint) {
        Pin::new(&mut self.get_mut().incoming).set_alloc_hint(hint);
    }
}

// At most one accepted application buffer plus its POST is outstanding.
// Waiting for the preceding response also propagates upload rejections
// before another chunk can be accepted.
struct Packets {
    endpoint: Arc<Endpoint>,
    tx: SendRequest<Chunk>,
    id: String,
    sequence: u64,
    pending: Option<BoxFuture<'static, io::Result<()>>>,
    finish: Option<oneshot::Sender<()>>,
    download: h2::SendStream<Chunk>,
}

impl Packets {
    fn end(&mut self) {
        if let Some(finish) = self.finish.take() {
            let _ = finish.send(());
            self.download.send_reset(Reason::CANCEL);
        }
    }
}

impl Drop for Packets {
    fn drop(&mut self) {
        self.end();
    }
}

impl SendStream for Packets {
    fn headroom(&self) -> usize {
        0
    }
    fn tailroom(&self) -> usize {
        0
    }
    fn poll_ready(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if self.finish.is_none() {
            return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
        }
        self.poll_flush(cx)
    }
    fn start_send(mut self: Pin<&mut Self>, mut buf: Buf) -> io::Result<()> {
        if self.finish.is_none() || self.pending.is_some() {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        if buf.as_slice().is_empty() {
            return Ok(());
        }
        let ep = self.endpoint.clone();
        let id = self.id.clone();
        let mut seq = self.sequence;
        const MAX_POST: usize = 1_000_000;
        self.sequence += buf.as_slice().len().div_ceil(MAX_POST) as u64;
        let tx = self.tx.clone();
        self.pending = Some(Box::pin(async move {
            let super::Kind::Xhttp(x) = &ep.kind else {
                unreachable!()
            };
            while !buf.as_slice().is_empty() {
                let size = buf.as_slice().len().min(MAX_POST);
                let request = request(&ep, x, "POST", &format!("{id}/{seq}"))
                    .header("content-length", size)
                    .body(())
                    .map_err(io::Error::other)?;
                let mut sender = tx.clone().ready().await.map_err(h2_io)?;
                let (response, mut body) = sender.send_request(request, false).map_err(h2_io)?;
                body.send_data(Chunk(buf.split_to(size)), true)
                    .map_err(h2_io)?;
                let response = response.await.map_err(h2_io)?;
                check_status(response.status())?;
                seq += 1;
            }
            Ok(())
        }));
        Ok(())
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if let Some(future) = &mut self.pending {
            let result = ready!(future.as_mut().poll(cx));
            self.pending = None;
            if result.is_err() {
                self.end();
            }
            return Poll::Ready(result);
        }
        Poll::Ready(Ok(()))
    }
    fn poll_close(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        ready!(self.as_mut().poll_flush(cx))?;
        self.end();
        Poll::Ready(Ok(()))
    }
}

#[test]
fn sequence_precedes_the_query() {
    assert_eq!(path("/test?foo=1", "id/0"), "/test/id/0?foo=1");
    assert_eq!(path("/test/?foo=1", "id"), "/test/id?foo=1");
    assert_eq!(path("/", ""), "/");
}
