//! Taildrop, the sending side: putting a file to a peer's peerAPI.
//!
//! As Tailscale's client does (`feature/taildrop/localapi.go`, Copyright
//! (c) Tailscale Inc & contributors, BSD-3-Clause): first ask the peer for
//! the block checksums of a partial file it kept from an earlier attempt
//! and skip the leading blocks that match, then `PUT` the rest with a
//! `Range: bytes=<offset>-` header.
use crate::{
    peerapi::escape,
    taildrop::{BLOCK, BlockChecksum, read_full},
};
use bytes::Bytes;
use futures_util::StreamExt;
use http::{Method, Request, StatusCode, header};
use http_body_util::{BodyExt, Empty, StreamBody};
use hyper::body::Frame;
use rivulet_core::{
    addr::Target,
    buf::BufPool,
    component::Dialer,
    flow::{FlowContext, Network},
    generation::Generation,
    share::{SendProgress, SendState, ShareError, ShareErrorKind},
    tag::Tag,
};
use std::{
    collections::HashMap,
    fs::File,
    io,
    net::{Ipv4Addr, SocketAddr},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::task::AbortHandle;

/// How long asking for the checksums may take, as in Tailscale's client.
const HASH_TIMEOUT: Duration = Duration::from_secs(10);
/// How long connecting to the peer may take.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
/// The checksums a peer may send: far more than any file needs.
const HASH_LIMIT: usize = 64 << 20;
/// Progress events while sending, at most this often.
const PROGRESS_EVERY: Duration = Duration::from_secs(1);
/// Bytes read from the file at a time.
const CHUNK: usize = 256 << 10;

/// One file to put.
#[derive(Clone, Debug)]
pub(crate) struct Transfer {
    pub(crate) id: String,
    /// The peer's name, for progress.
    pub(crate) target: String,
    pub(crate) name: String,
    pub(crate) size: u64,
    /// The peer's peerAPI.
    pub(crate) address: SocketAddr,
}

impl Transfer {
    fn progress(&self, sent: u64, state: SendState, error: Option<String>) -> SendProgress {
        SendProgress {
            id: self.id.clone(),
            target: self.target.clone(),
            name: self.name.clone(),
            size: self.size,
            sent,
            state,
            error,
        }
    }
}

/// A transfer in progress: what it is, the bytes the peer has, its task.
type Running = (Transfer, Arc<AtomicU64>, AbortHandle);

/// Outgoing transfers in progress, by identifier.
#[derive(Debug, Default)]
pub(crate) struct Outgoing {
    running: Mutex<HashMap<String, Running>>,
}

/// What a sending task needs.
pub(crate) struct Link {
    /// Opens connections through the tailnet.
    pub(crate) dialer: Arc<dyn Dialer>,
    pub(crate) tag: Tag,
    pub(crate) pool: BufPool,
    /// Publishes progress.
    pub(crate) emit: Arc<dyn Fn(SendProgress) + Send + Sync>,
}

impl Outgoing {
    /// Starts `transfer` of `file`.
    pub(crate) fn start(
        self: &Arc<Self>,
        transfer: Transfer,
        file: File,
        link: Link,
    ) -> Result<(), ShareError> {
        let mut running = self.running.lock().unwrap_or_else(|e| e.into_inner());
        if running.contains_key(&transfer.id) {
            return Err(ShareError::new(
                ShareErrorKind::Invalid,
                format!("a transfer '{}' is running already", transfer.id),
            ));
        }
        let sent = Arc::new(AtomicU64::new(0));
        let (outgoing, job, counter) = (self.clone(), transfer.clone(), sent.clone());
        let emit = link.emit.clone();
        emit(transfer.progress(0, SendState::Sending, None));
        let task = tokio::spawn(async move {
            let run = put(&job, file, &link, &counter);
            tokio::pin!(run);
            let result = loop {
                tokio::select! {
                    result = &mut run => break result,
                    () = tokio::time::sleep(PROGRESS_EVERY) => {
                        emit(job.progress(counter.load(Ordering::Relaxed), SendState::Sending, None));
                    }
                }
            };
            let sent = counter.load(Ordering::Relaxed);
            let progress = match result {
                Ok(()) => {
                    tracing::info!(name = %job.name, to = %job.target, size = job.size, "taildrop: sent a file");
                    job.progress(job.size, SendState::Done, None)
                }
                Err(error) => {
                    tracing::info!(name = %job.name, to = %job.target, %error, "taildrop: sending failed");
                    job.progress(sent, SendState::Failed, Some(error))
                }
            };
            outgoing
                .running
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&job.id);
            emit(progress);
        });
        running.insert(transfer.id.clone(), (transfer, sent, task.abort_handle()));
        Ok(())
    }

    /// Cancels transfer `id`; answers with its last progress.
    pub(crate) fn cancel(&self, id: &str) -> Result<SendProgress, ShareError> {
        let (transfer, sent, task) = self
            .running
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(id)
            .ok_or_else(|| {
                ShareError::new(
                    ShareErrorKind::NotFound,
                    format!("no transfer '{id}' is running"),
                )
            })?;
        task.abort();
        Ok(transfer.progress(sent.load(Ordering::Relaxed), SendState::Canceled, None))
    }

    /// Cancels every transfer, when the endpoint stops.
    pub(crate) fn cancel_all(&self) {
        for (_, (_, _, task)) in self
            .running
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain()
        {
            task.abort();
        }
    }
}

type Sender =
    hyper::client::conn::http1::SendRequest<http_body_util::combinators::BoxBody<Bytes, io::Error>>;

/// Opens an HTTP/1.1 connection to the peer's peerAPI.
async fn connect(transfer: &Transfer, link: &Link) -> Result<Sender, String> {
    let ctx = FlowContext::new(
        Network::Tcp,
        link.tag.clone(),
        SocketAddr::new(Ipv4Addr::UNSPECIFIED.into(), 0),
        Target::Socket(transfer.address),
        Generation::default(),
    );
    let stream = tokio::time::timeout(
        CONNECT_TIMEOUT,
        link.dialer.connect(&ctx, &Target::Socket(transfer.address)),
    )
    .await
    .map_err(|_| format!("connecting to {}: timed out", transfer.target))?
    .map_err(|e| format!("connecting to {}: {e}", transfer.target))?;
    let io = hyper_util::rt::TokioIo::new(rivulet_core::compat::into_tokio_coalescing(
        stream,
        link.pool.clone(),
    ));
    let (sender, connection) = hyper::client::conn::http1::handshake(io)
        .await
        .map_err(|e| format!("HTTP: {e}"))?;
    tokio::spawn(async move {
        let _ = connection.await;
    });
    Ok(sender)
}

fn request(transfer: &Transfer, method: Method) -> http::request::Builder {
    Request::builder()
        .method(method)
        .uri(format!("/v0/put/{}", escape(&transfer.name)))
        .header(header::HOST, transfer.address.to_string())
        .header(header::USER_AGENT, "Rivulet")
}

/// How much of the file the peer has already: the leading blocks whose
/// checksums match. Any failure means none.
async fn resume_offset(transfer: &Transfer, file: &File, link: &Link) -> u64 {
    let ask = async {
        let mut sender = connect(transfer, link).await?;
        let response = sender
            .send_request(
                request(transfer, Method::GET)
                    .body(Empty::new().map_err(|never| match never {}).boxed())
                    .expect("valid request"),
            )
            .await
            .map_err(|e| e.to_string())?;
        if response.status() != StatusCode::OK {
            // Older peers without resume answer 404 or 405.
            return Err(format!("HTTP {}", response.status()));
        }
        let body = http_body_util::Limited::new(response.into_body(), HASH_LIMIT)
            .collect()
            .await
            .map_err(|e| e.to_string())?
            .to_bytes();
        Ok::<_, String>(body)
    };
    let body = match tokio::time::timeout(HASH_TIMEOUT, ask).await {
        Ok(Ok(body)) => body,
        Ok(Err(e)) => {
            tracing::debug!(error = %e, "taildrop: no checksums to resume with");
            return 0;
        }
        Err(_) => return 0,
    };
    let Ok(file) = file.try_clone() else { return 0 };
    tokio::task::spawn_blocking(move || matching_prefix(&body, &file))
        .await
        .unwrap_or(0)
}

/// The length of the leading blocks of `file` that match the checksums in
/// `lines` (Go's `resumeReader`).
pub(crate) fn matching_prefix(lines: &[u8], file: &File) -> u64 {
    let mut offset: u64 = 0;
    let mut block = vec![0; BLOCK];
    for line in lines.split(|b| *b == b'\n').filter(|l| !l.is_empty()) {
        let Ok(sum) = serde_json::from_slice::<BlockChecksum>(line) else {
            break;
        };
        let Ok(size) = usize::try_from(sum.size) else {
            break;
        };
        if sum.algorithm != "sha256" || size == 0 || size > BLOCK {
            break;
        }
        let n = match read_full(&mut Reader { file, at: offset }, &mut block[..size]) {
            Ok(n) => n,
            Err(_) => break,
        };
        if n != size || BlockChecksum::of(&block[..n]).checksum != sum.checksum {
            break;
        }
        offset += n as u64;
    }
    offset
}

/// Reads a file from an offset, wherever its position is.
struct Reader<'a> {
    file: &'a File,
    at: u64,
}

impl io::Read for Reader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        #[cfg(unix)]
        let n = std::os::unix::fs::FileExt::read_at(self.file, buf, self.at)?;
        // Moves the position, which nothing here uses.
        #[cfg(windows)]
        let n = std::os::windows::fs::FileExt::seek_read(self.file, buf, self.at)?;
        self.at += n as u64;
        Ok(n)
    }
}

/// Puts the file, counting what the peer has in `sent`.
async fn put(
    transfer: &Transfer,
    file: File,
    link: &Link,
    sent: &Arc<AtomicU64>,
) -> Result<(), String> {
    let offset = resume_offset(transfer, &file, link)
        .await
        .min(transfer.size);
    if offset > 0 {
        tracing::info!(name = %transfer.name, offset, "taildrop: resuming");
    }
    sent.store(offset, Ordering::Relaxed);
    let mut reader = tokio::fs::File::from_std(file);
    use tokio::io::{AsyncReadExt, AsyncSeekExt};
    reader
        .seek(io::SeekFrom::Start(offset))
        .await
        .map_err(|e| format!("reading the file: {e}"))?;
    let remaining = transfer.size - offset;
    let counter = sent.clone();
    let chunks = tokio_util::io::ReaderStream::with_capacity(reader.take(remaining), CHUNK).map(
        move |chunk| {
            chunk.map(|bytes| {
                counter.fetch_add(bytes.len() as u64, Ordering::Relaxed);
                Frame::data(bytes)
            })
        },
    );
    let mut builder =
        request(transfer, Method::PUT).header(header::CONTENT_LENGTH, remaining.to_string());
    if offset > 0 {
        builder = builder.header(header::RANGE, format!("bytes={offset}-"));
    }
    let mut sender = connect(transfer, link).await?;
    let response = sender
        .send_request(
            builder
                .body(BodyExt::boxed(StreamBody::new(chunks)))
                .expect("valid request"),
        )
        .await
        .map_err(|e| format!("sending: {e}"))?;
    let status = response.status();
    let body = http_body_util::Limited::new(response.into_body(), 4096)
        .collect()
        .await
        .map(|b| String::from_utf8_lossy(&b.to_bytes()).trim().to_owned())
        .unwrap_or_default();
    if status != StatusCode::OK {
        return Err(if body.is_empty() {
            format!("the device answered HTTP {status}")
        } else {
            format!("the device answered HTTP {status}: {body}")
        });
    }
    if sent.load(Ordering::Relaxed) < transfer.size {
        return Err("the file got shorter while it was sent".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn resume_skips_the_matching_blocks() {
        let mut file = tempfile::tempfile().unwrap();
        let data: Vec<u8> = (0..BLOCK * 2 + 100).map(|i| (i % 251) as u8).collect();
        file.write_all(&data).unwrap();
        let line = |block: &[u8]| {
            let mut l = serde_json::to_vec(&BlockChecksum::of(block)).unwrap();
            l.push(b'\n');
            l
        };
        let mut lines = line(&data[..BLOCK]);
        lines.extend(line(&data[BLOCK..BLOCK * 2]));
        assert_eq!(matching_prefix(&lines, &file), (BLOCK * 2) as u64);
        // A partial last block the peer has counts too.
        lines.extend(line(&data[BLOCK * 2..BLOCK * 2 + 50]));
        assert_eq!(matching_prefix(&lines, &file), (BLOCK * 2 + 50) as u64);
        // The first mismatch stops it.
        let mut other = line(&data[..BLOCK]);
        other.extend(line(&[0; BLOCK]));
        other.extend(line(&data[BLOCK * 2..]));
        assert_eq!(matching_prefix(&other, &file), BLOCK as u64);
        assert_eq!(matching_prefix(b"", &file), 0);
        assert_eq!(matching_prefix(b"garbage\n", &file), 0);
        // A peer with more than this file has.
        let longer = line(&[1; 10]);
        let short = tempfile::tempfile().unwrap();
        assert_eq!(matching_prefix(&longer, &short), 0);
    }
}
