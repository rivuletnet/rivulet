//! Vision framing and directional TLS handoff for VLESS.
mod frame;
mod inspect;
#[cfg(target_os = "linux")]
mod relay;

#[cfg(target_os = "linux")]
pub(crate) use relay::duplex;

use crate::wire;
use frame::{Command, Decoder, MAX_CONTENT};
use inspect::Probe;
use rivulet_tls::HandoffStream;
use std::{
    cell::Cell,
    collections::VecDeque,
    future::Future,
    io,
    pin::Pin,
    sync::{Arc, Mutex},
    task::{Context, Poll, Wake, Waker, ready},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    time::{Sleep, sleep},
};

const WAIT_FIRST: Duration = Duration::from_millis(500);
const MAX_BATCH: usize = 64 * 1024;
const INPUT_SIZE: usize = 16 * 1024;
const UDP_OBSERVATIONS: u8 = 7;

thread_local! {
    // Only streams with unread input need to keep their own allocation.
    static INPUT_BUFFER: Cell<Option<Box<[u8]>>> = const { Cell::new(None) };
}

pub(crate) struct Stream<S> {
    tls: HandoffStream<S>,
    uuid: [u8; 16],
    request: Option<Vec<u8>>,
    deadline: Option<Pin<Box<Sleep>>>,
    opening: bool,
    open_wakers: Arc<OpenWakers>,
    decoder: Decoder,
    incoming: Option<Box<[u8]>>,
    input_start: usize,
    input_end: usize,
    probe: Probe,
    udp_observations: Option<u8>,
    writes: VecDeque<Vec<u8>>,
    output_offset: usize,
    end_upload: Option<Command>,
    unframed: bool,
}

#[cfg(not(target_os = "linux"))]
pub(crate) use rivulet_core::compat::from_tokio_with_local_addr as duplex;

impl<S> Stream<S> {
    pub(crate) fn new(tls: HandoffStream<S>, uuid: [u8; 16], command: wire::Command<'_>) -> Self {
        let tcp = matches!(command, wire::Command::Tcp(_));
        Self {
            tls,
            uuid,
            request: Some(wire::vision_request(&uuid, command)),
            deadline: None,
            opening: true,
            open_wakers: Arc::default(),
            decoder: Decoder::new(uuid, tcp),
            incoming: None,
            input_start: 0,
            input_end: 0,
            probe: Probe::default(),
            udp_observations: (!tcp).then_some(0),
            writes: VecDeque::new(),
            output_offset: 0,
            end_upload: None,
            unframed: false,
        }
    }

    fn queue(&mut self, data: &[u8]) -> usize {
        let first = self.request.is_some();
        let (end, n) = if let Some(count) = &mut self.udp_observations {
            *count = count.saturating_add(u8::from(!data.is_empty()));
            let command = if *count >= UDP_OBSERVATIONS {
                Command::End
            } else {
                Command::Continue
            };
            (command, data.len())
        } else {
            self.probe.upload(data)
        };
        let (end, n) = if first {
            (Command::Continue, data.len())
        } else {
            (end, n)
        };
        let data = &data[..n];
        let long = self.probe.tls_hint() || (first && data.is_empty());
        let mut chunk_count = data.len().div_ceil(MAX_CONTENT).max(1);
        let mut chunks = data.chunks(MAX_CONTENT);
        while chunk_count > 0 {
            chunk_count -= 1;
            let data = chunks.next().unwrap_or_default();
            let mut frame = self.request.take().unwrap_or_default();
            let marker = (!frame.is_empty()).then_some(&self.uuid);
            let command = if chunk_count == 0 {
                end
            } else {
                Command::Continue
            };
            frame::append(&mut frame, marker, command, data, long);
            self.writes.push_back(frame);
        }
        if first {
            self.deadline = None;
            self.open_wakers.wake_by_ref();
        }
        if end != Command::Continue {
            self.end_upload = Some(end);
        }
        n
    }

    fn observe_download(&mut self, bytes: &[u8]) {
        if !bytes.is_empty() && !self.unframed {
            if let Some(count) = &mut self.udp_observations {
                *count = count.saturating_add(1);
            } else {
                self.probe.download(bytes);
            }
        }
    }

    fn recycle_drained_input(&mut self) {
        if self.input_start == self.input_end
            && let Some(input) = self.incoming.take()
        {
            self.input_start = 0;
            self.input_end = 0;
            INPUT_BUFFER.set(Some(input));
        }
    }
}

#[derive(Default)]
struct OpenWakers(Mutex<[Option<Waker>; 2]>);

impl OpenWakers {
    fn register(&self, side: usize, waker: &Waker) {
        self.0.lock().expect("opening wakers")[side] = Some(waker.clone());
    }
}

impl Wake for OpenWakers {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        let wakers = std::mem::take(&mut *self.0.lock().expect("opening wakers"));
        for waker in wakers.into_iter().flatten() {
            waker.wake();
        }
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> Stream<S> {
    fn drain_output(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        while let Some(frame) = self.writes.front() {
            let n = ready!(Pin::new(&mut self.tls).poll_write(cx, &frame[self.output_offset..]))?;
            if n == 0 {
                return Poll::Ready(Err(io::ErrorKind::WriteZero.into()));
            }
            self.output_offset += n;
            if self.output_offset == frame.len() {
                self.writes.pop_front();
                self.output_offset = 0;
            }
        }
        if let Some(command) = self.end_upload {
            if command == Command::Direct {
                ready!(self.tls.poll_switch_write(cx))?;
            }
            self.end_upload = None;
            self.unframed = true;
        }
        Poll::Ready(Ok(()))
    }

    fn poll_open(&mut self, cx: &mut Context<'_>, read: bool) -> Poll<io::Result<()>> {
        if !self.opening {
            return Poll::Ready(Ok(()));
        }
        self.open_wakers.register(usize::from(read), cx.waker());
        if self.request.is_some() {
            let deadline = self
                .deadline
                .get_or_insert_with(|| Box::pin(sleep(WAIT_FIRST)));
            ready!(deadline.as_mut().poll(cx));
            self.queue(&[]);
            self.open_wakers.register(usize::from(read), cx.waker());
        }
        let waker = Waker::from(self.open_wakers.clone());
        let mut shared = Context::from_waker(&waker);
        let result = (|| {
            ready!(self.drain_output(&mut shared))?;
            Pin::new(&mut self.tls).poll_flush(&mut shared)
        })();
        if result.is_ready() {
            self.opening = false;
            self.open_wakers.wake_by_ref();
        }
        result
    }

    fn poll_input(
        &mut self,
        cx: &mut Context<'_>,
        dst: &mut ReadBuf<'_>,
        mut take_socket: impl FnMut(&mut HandoffStream<S>) -> bool,
    ) -> Poll<io::Result<()>> {
        ready!(self.poll_open(cx, true))?;
        let before = dst.filled().len();
        for _ in 0..32 {
            if self.input_start < self.input_end {
                let incoming = self.incoming.as_ref().expect("staged Vision input");
                let mut data = &incoming[self.input_start..self.input_end];
                self.decoder.consume(&mut data, dst)?;
                self.input_start = self.input_end - data.len();
                self.recycle_drained_input();
                if self.decoder.direct() {
                    self.tls.switch_read();
                }
                if dst.filled().len() > before {
                    return Poll::Ready(Ok(()));
                }
            }
            if self.decoder.unframed() {
                if take_socket(&mut self.tls) {
                    return Poll::Ready(Ok(()));
                }
                return Pin::new(&mut self.tls).poll_read(cx, dst);
            }
            let incoming = self.incoming.get_or_insert_with(|| {
                INPUT_BUFFER
                    .take()
                    .unwrap_or_else(|| vec![0; INPUT_SIZE].into_boxed_slice())
            });
            let mut buf = ReadBuf::new(incoming);
            let result = Pin::new(&mut self.tls).poll_read(cx, &mut buf);
            self.input_start = 0;
            self.input_end = buf.filled().len();
            self.recycle_drained_input();
            ready!(result)?;
            if self.input_end == 0 {
                return Poll::Ready(self.decoder.eof());
            }
        }
        cx.waker().wake_by_ref();
        Poll::Pending
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> AsyncRead for Stream<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        dst: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if dst.remaining() == 0 {
            return Poll::Ready(Ok(()));
        }
        let before = dst.filled().len();
        let result = self.poll_input(cx, dst, |_| false);
        self.observe_download(&dst.filled()[before..]);
        result
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> AsyncWrite for Stream<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        if data.is_empty() {
            return Poll::Ready(Ok(0));
        }
        if self.request.is_none() {
            ready!(self.poll_open(cx, false))?;
        }
        ready!(self.drain_output(cx))?;
        if self.unframed {
            return Pin::new(&mut self.tls).poll_write(cx, data);
        }
        Poll::Ready(Ok(self.queue(&data[..data.len().min(MAX_BATCH)])))
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if self.request.is_none() {
            ready!(self.poll_open(cx, false))?;
        }
        ready!(self.drain_output(cx))?;
        Pin::new(&mut self.tls).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if self.request.is_some() {
            self.queue(&[]);
        }
        ready!(self.as_mut().poll_flush(cx))?;
        Pin::new(&mut self.tls).poll_shutdown(cx)
    }
}
