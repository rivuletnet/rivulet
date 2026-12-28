//! TLS 1.3 record I/O with independent receive and send handoffs.
use crate::{Error, TlsStream};
use std::{
    cell::Cell,
    io,
    pin::Pin,
    task::{Context, Poll, ready},
};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

const HEADER: usize = 5;
const LOOKAHEAD: usize = 16 * 1024 + 256 + HEADER;

thread_local! {
    // Keep one drained allocation per worker for the next TLS poll.
    static RECORD_BUFFER: Cell<Option<Box<[u8]>>> = const { Cell::new(None) };
}

/// A TLS 1.3 connection whose two directions can switch to the underlying stream.
#[derive(Debug)]
pub struct HandoffStream<S> {
    tls: TlsStream<RecordIo<S>>,
    read_direct: bool,
    write: WriteMode,
}

#[derive(Debug, PartialEq, Eq)]
enum WriteMode {
    Tls,
    Flushing,
    Direct,
}

impl<S: AsyncRead + AsyncWrite + Unpin> HandoffStream<S> {
    pub(crate) fn new(mut tls: TlsStream<RecordIo<S>>) -> Result<Self, Error> {
        if tls.protocol_version() != "TLSv1.3" {
            return Err(Error::Handshake("stream handoff requires TLS 1.3".into()));
        }
        tls.0.get_mut().read = Some(RecordReader::new());
        Ok(Self {
            tls,
            read_direct: false,
            write: WriteMode::Tls,
        })
    }

    /// Stops providing ciphertext to TLS. The next read returns any pending
    /// plaintext, then the raw bytes already read from the underlying stream.
    /// Call after consuming the switch marker, between completed reads.
    pub fn switch_read(&mut self) {
        self.read_direct = true;
    }

    /// The lower stream is available for receive handoff once TLS and record
    /// I/O have returned all buffered plaintext and read-ahead bytes.
    pub fn read_handoff(&mut self) -> Option<&mut S> {
        if !self.read_direct || self.tls.0.ssl().pending() != 0 {
            return None;
        }
        let io = self.tls.0.get_mut();
        let reader = io.read.as_ref().expect("record reader");
        (reader.start == reader.end).then_some(&mut io.inner)
    }

    /// The lower stream is available for send handoff once TLS output is
    /// sealed and the lower writer has flushed.
    pub fn write_handoff(&mut self) -> Option<&mut S> {
        (self.write == WriteMode::Direct).then(|| &mut self.tls.0.get_mut().inner)
    }

    /// Flushes the final TLS write before switching to the underlying stream.
    /// Call after all of the final plaintext has been accepted by `poll_write`.
    pub fn poll_switch_write(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if self.write != WriteMode::Direct {
            self.write = WriteMode::Flushing;
            let io = self.tls.0.get_mut();
            io.suppress_tls_writes = true;
            ready!(Pin::new(&mut io.inner).poll_flush(cx))?;
            self.write = WriteMode::Direct;
        }
        Poll::Ready(Ok(()))
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> AsyncRead for HandoffStream<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if buf.remaining() == 0 {
            return Poll::Ready(Ok(()));
        }
        if self.read_direct {
            if self.tls.0.ssl().pending() > 0 {
                return Pin::new(&mut self.tls).poll_read(cx, buf);
            }
            return self.tls.0.get_mut().poll_raw_read(cx, buf);
        }

        // A control or empty record can consume a read allowance without
        // delivering plaintext. Grant the next record only after SSL_read
        // returns control. Yield periodically on a long run of such records.
        for _ in 0..32 {
            let result = Pin::new(&mut self.tls).poll_read(cx, buf);
            let reader = self.tls.0.get_mut().read.as_mut().expect("record reader");
            if !result.is_pending() || !reader.at_boundary {
                reader.recycle_drained();
                return result;
            }
            reader.remaining = None;
            reader.at_boundary = false;
        }
        self.tls
            .0
            .get_mut()
            .read
            .as_mut()
            .expect("record reader")
            .recycle_drained();
        cx.waker().wake_by_ref();
        Poll::Pending
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> AsyncWrite for HandoffStream<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match self.write {
            WriteMode::Tls => Pin::new(&mut self.tls).poll_write(cx, buf),
            WriteMode::Flushing => {
                Poll::Ready(Err(io::Error::other("TLS write handoff in progress")))
            }
            WriteMode::Direct => Pin::new(&mut self.tls.0.get_mut().inner).poll_write(cx, buf),
        }
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.tls.0.get_mut().inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if self.read_direct || self.write != WriteMode::Tls {
            if self.write == WriteMode::Flushing {
                ready!(self.poll_switch_write(cx))?;
            }
            let io = self.tls.0.get_mut();
            io.suppress_tls_writes = true;
            Pin::new(&mut io.inner).poll_shutdown(cx)
        } else {
            Pin::new(&mut self.tls).poll_shutdown(cx)
        }
    }
}

#[derive(Debug)]
pub(crate) struct RecordIo<S> {
    inner: S,
    read: Option<RecordReader>,
    suppress_tls_writes: bool,
}

impl<S> RecordIo<S> {
    pub(crate) fn new(inner: S) -> Self {
        Self {
            inner,
            read: None,
            suppress_tls_writes: false,
        }
    }
}

impl<S: AsyncRead + Unpin> RecordIo<S> {
    fn poll_raw_read(
        &mut self,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let reader = self.read.as_mut().expect("record reader");
        if reader.start < reader.end {
            reader.copy_to(buf, usize::MAX);
            reader.recycle_drained();
            return Poll::Ready(Ok(()));
        }
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for RecordIo<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = &mut *self;
        match &mut this.read {
            Some(reader) => reader.poll_record(Pin::new(&mut this.inner), cx, buf),
            None => Pin::new(&mut this.inner).poll_read(cx, buf),
        }
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for RecordIo<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        // TLS may try to send an alert from a read operation. Once the wire
        // direction has handed off, consume such output only at the BIO.
        if self.suppress_tls_writes {
            Poll::Ready(Ok(buf.len()))
        } else {
            Pin::new(&mut self.inner).poll_write(cx, buf)
        }
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if self.suppress_tls_writes {
            Poll::Ready(Ok(()))
        } else {
            Pin::new(&mut self.inner).poll_flush(cx)
        }
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

#[derive(Debug)]
struct RecordReader {
    bytes: Option<Box<[u8]>>,
    start: usize,
    end: usize,
    remaining: Option<usize>,
    at_boundary: bool,
}

impl RecordReader {
    fn new() -> Self {
        Self {
            bytes: None,
            start: 0,
            end: 0,
            remaining: None,
            at_boundary: false,
        }
    }

    fn recycle_drained(&mut self) {
        if self.start == self.end
            && let Some(bytes) = self.bytes.take()
        {
            self.start = 0;
            self.end = 0;
            RECORD_BUFFER.set(Some(bytes));
        }
    }

    fn copy_to(&mut self, out: &mut ReadBuf<'_>, limit: usize) -> usize {
        let len = (self.end - self.start).min(out.remaining()).min(limit);
        let bytes = self.bytes.as_ref().expect("staged record bytes");
        out.put_slice(&bytes[self.start..self.start + len]);
        self.start += len;
        len
    }

    fn poll_record(
        &mut self,
        mut inner: Pin<&mut impl AsyncRead>,
        cx: &mut Context<'_>,
        out: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if self.remaining == Some(0) {
            self.at_boundary = true;
            return Poll::Pending;
        }
        let needed = if self.remaining.is_none() { HEADER } else { 1 };
        let bytes = self.bytes.get_or_insert_with(|| {
            RECORD_BUFFER
                .take()
                .unwrap_or_else(|| vec![0; LOOKAHEAD].into_boxed_slice())
        });
        if self.end - self.start < needed {
            bytes.copy_within(self.start..self.end, 0);
            self.end -= self.start;
            self.start = 0;
            while self.end < needed {
                let mut buf = ReadBuf::new(&mut bytes[self.end..]);
                ready!(inner.as_mut().poll_read(cx, &mut buf))?;
                if buf.filled().is_empty() {
                    return if self.end == 0 && self.remaining.is_none() {
                        Poll::Ready(Ok(()))
                    } else {
                        Poll::Ready(Err(io::ErrorKind::UnexpectedEof.into()))
                    };
                }
                self.end += buf.filled().len();
            }
        }
        let remaining = self.remaining.unwrap_or_else(|| {
            HEADER
                + usize::from(u16::from_be_bytes([
                    bytes[self.start + 3],
                    bytes[self.start + 4],
                ]))
        });
        self.remaining = Some(remaining - self.copy_to(out, remaining));
        Poll::Ready(Ok(()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ChromeProfile, ClientConfig, RootStore, ServerConfig, ServerName};
    use boring::{
        ec::{EcGroup, EcKey},
        nid::Nid,
        pkey::PKey,
    };
    use foreign_types::ForeignTypeRef;
    use std::{
        ffi::{c_int, c_void},
        future::poll_fn,
        sync::atomic::{AtomicUsize, Ordering},
        time::Duration,
    };
    use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};

    struct PartialIo {
        inner: DuplexStream,
        wait: bool,
        flush_wait: bool,
        pending_writes: usize,
        read_calls: usize,
    }

    impl PartialIo {
        fn new(inner: DuplexStream) -> Self {
            Self {
                inner,
                wait: false,
                flush_wait: false,
                pending_writes: 0,
                read_calls: 0,
            }
        }
    }

    impl AsyncRead for PartialIo {
        fn poll_read(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &mut ReadBuf<'_>,
        ) -> Poll<io::Result<()>> {
            self.read_calls += 1;
            Pin::new(&mut self.inner).poll_read(cx, buf)
        }
    }

    impl AsyncWrite for PartialIo {
        fn poll_write(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &[u8],
        ) -> Poll<io::Result<usize>> {
            self.wait = !self.wait;
            if self.wait {
                self.pending_writes += 1;
                cx.waker().wake_by_ref();
                return Poll::Pending;
            }
            Pin::new(&mut self.inner).poll_write(cx, &buf[..buf.len().min(7)])
        }

        fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            self.flush_wait = !self.flush_wait;
            if self.flush_wait {
                cx.waker().wake_by_ref();
                return Poll::Pending;
            }
            Pin::new(&mut self.inner).poll_flush(cx)
        }

        fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Pin::new(&mut self.inner).poll_shutdown(cx)
        }
    }

    async fn pair() -> (HandoffStream<PartialIo>, HandoffStream<PartialIo>) {
        let group = EcGroup::from_curve_name(Nid::X9_62_PRIME256V1).unwrap();
        let key = || PKey::from_ec_key(EcKey::generate(&group).unwrap()).unwrap();
        let (ca_key, leaf_key) = (key(), key());
        let ca = crate::tests::certificate("Loopback CA", &ca_key, None);
        let leaf = crate::tests::certificate("handoff.test", &leaf_key, Some((&ca, &ca_key)));
        let client = ClientConfig::builder(ChromeProfile::v154())
            .root_store(RootStore::from_pem(&ca.to_pem().unwrap()).unwrap())
            .build()
            .unwrap();
        let server = ServerConfig::builder(
            &leaf.to_pem().unwrap(),
            &leaf_key.private_key_to_pem_pkcs8().unwrap(),
        )
        .build()
        .unwrap();
        let (a, b) = tokio::io::duplex(65536);
        let name = ServerName::Dns("handoff.test".into());
        let (client, server) = tokio::join!(
            client.connect_with_handoff(&name, PartialIo::new(a)),
            server.accept(RecordIo::new(PartialIo::new(b))),
        );
        (
            client.unwrap(),
            HandoffStream::new(server.unwrap()).unwrap(),
        )
    }

    async fn read_exact(stream: &mut HandoffStream<PartialIo>, expected: &[u8]) {
        let mut data = vec![0; expected.len()];
        stream.read_exact(&mut data).await.unwrap();
        assert_eq!(data, expected);
    }

    static TICKETS: AtomicUsize = AtomicUsize::new(0);

    #[tokio::test]
    async fn idle_tls_does_not_keep_an_empty_record_buffer() {
        tokio::time::timeout(Duration::from_secs(5), async {
            let (mut client, mut server) = pair().await;
            for message in [b"first".as_slice(), b"second".as_slice()] {
                client.write_all(message).await.unwrap();
                read_exact(&mut server, message).await;
                poll_fn(|cx| {
                    let mut byte = [0];
                    let mut buf = ReadBuf::new(&mut byte);
                    assert!(Pin::new(&mut server).poll_read(cx, &mut buf).is_pending());
                    let reader = server.tls.0.get_ref().read.as_ref().unwrap();
                    assert!(reader.bytes.is_none());
                    Poll::Ready(())
                })
                .await;
            }
        })
        .await
        .unwrap();
    }

    unsafe extern "C" fn count_tickets(
        write: c_int,
        _: c_int,
        content_type: c_int,
        data: *const c_void,
        len: usize,
        _: *mut boring_sys::SSL,
        _: *mut c_void,
    ) {
        if write == 0 && content_type == boring_sys::SSL3_RT_HANDSHAKE && len > 0 {
            // SAFETY: BoringSSL supplies a live message of the indicated length.
            let kind = unsafe { *data.cast::<u8>() };
            if kind == boring_sys::SSL3_MT_NEW_SESSION_TICKET as u8 {
                TICKETS.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    #[tokio::test]
    async fn hands_off_in_each_direction_without_losing_record_tails() {
        tokio::time::timeout(Duration::from_secs(5), async {
            let (mut client, mut server) = pair().await;
            // SAFETY: the live SSL handle is exclusively used by this test
            // and the callback uses only static state.
            unsafe {
                boring_sys::SSL_set_msg_callback(client.tls.0.ssl().as_ptr(), Some(count_tickets));
            }
            let initial = client.tls.0.get_ref().inner.pending_writes;
            client
                .write_all(b"first part of final frame")
                .await
                .unwrap();
            client
                .write_all(b"last part of final frame;plaintext tail")
                .await
                .unwrap();
            poll_fn(|cx| client.poll_switch_write(cx)).await.unwrap();
            assert!(client.tls.0.get_ref().inner.pending_writes > initial);
            let prefix = b"\x17\x03\x03";
            client.write_all(prefix).await.unwrap();

            let initial = server.tls.0.get_ref().inner.read_calls;
            read_exact(
                &mut server,
                b"first part of final framelast part of final frame;",
            )
            .await;
            let reader = server.tls.0.get_ref().read.as_ref().unwrap();
            assert_eq!(
                &reader.bytes.as_ref().unwrap()[reader.start..reader.end],
                prefix
            );
            assert_eq!(server.tls.0.get_ref().inner.read_calls - initial, 1);
            assert_eq!(server.tls.0.ssl().pending(), b"plaintext tail".len());

            assert!(server.read_handoff().is_none());
            server.switch_read();
            assert!(server.read_handoff().is_none());
            read_exact(&mut server, b"plaintext tail").await;
            assert!(server.read_handoff().is_none());
            read_exact(&mut server, prefix).await;
            assert!(
                server
                    .tls
                    .0
                    .get_ref()
                    .read
                    .as_ref()
                    .unwrap()
                    .bytes
                    .is_none()
            );
            assert!(server.read_handoff().is_some());
            assert!(server.write_handoff().is_none());
            client.write_all(b"\x00\x04body").await.unwrap();
            client.shutdown().await.unwrap();
            let mut upload = Vec::new();
            server.read_to_end(&mut upload).await.unwrap();
            assert_eq!(upload, b"\x00\x04body");

            // The reverse direction is still TLS. The next write sends a
            // KeyUpdate before the application data; decoding that data depends
            // on handling it. The TLS acknowledgement cannot reach the wire.
            // SAFETY: the SSL handle is live, established, and exclusively used
            // by this test between asynchronous I/O operations.
            let updated = unsafe {
                boring_sys::SSL_key_update(
                    server.tls.0.ssl().as_ptr(),
                    boring_sys::SSL_KEY_UPDATE_REQUESTED as _,
                )
            };
            assert_eq!(updated, 1);
            server.write_all(b"reverse TLS").await.unwrap();
            poll_fn(|cx| server.poll_switch_write(cx)).await.unwrap();
            server.write_all(b"reverse raw").await.unwrap();
            server.shutdown().await.unwrap();

            read_exact(&mut client, b"reverse TLS").await;
            assert!(TICKETS.load(Ordering::Relaxed) > 0);
            client.switch_read();
            let mut download = Vec::new();
            client.read_to_end(&mut download).await.unwrap();
            assert_eq!(download, b"reverse raw");
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn does_not_write_tls_alerts_after_write_handoff() {
        tokio::time::timeout(Duration::from_secs(5), async {
            let (mut client, mut server) = pair().await;
            client.write_all(b"marker").await.unwrap();
            poll_fn(|cx| {
                assert!(client.poll_switch_write(cx).is_pending());
                Poll::Ready(())
            })
            .await;
            assert!(client.write_handoff().is_none());
            read_exact(&mut server, b"marker").await;
            server.switch_read();

            // Present a syntactically framed but invalid ciphertext to force
            // BoringSSL's fatal alert on the still-encrypted receive side.
            let invalid = b"\x17\x03\x03\x00\x01\x00";
            server
                .tls
                .0
                .get_mut()
                .inner
                .write_all(invalid)
                .await
                .unwrap();
            let error = client.read_u8().await.unwrap_err();
            assert!(error.to_string().contains("DECRYPTION_FAILED"), "{error:?}");
            poll_fn(|cx| client.poll_switch_write(cx)).await.unwrap();
            assert!(client.write_handoff().is_some());
            client.write_all(b"raw only").await.unwrap();
            client.shutdown().await.unwrap();

            let mut actual = Vec::new();
            server.read_to_end(&mut actual).await.unwrap();
            assert_eq!(actual, b"raw only");
        })
        .await
        .unwrap();
    }
}
