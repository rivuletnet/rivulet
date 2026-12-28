//! UDP over TCP (`specs/snell.md`, "UDP over TCP"): one dedicated
//! connection per session, never reused. The request goes alone in its own
//! record, and datagrams follow only after the server's answer.
use crate::{
    conn::{Conn, Frame, Reader, Writer},
    record::{RecordError, Unit},
    request::{self, Downstream, Reply},
};
use rivulet_core::{
    addr::Target,
    buf::AllocHint,
    datagram::{Datagram, DatagramSession, RecvDatagrams, SendDatagrams},
    error::{FlowError, FlowErrorKind},
};
use std::{
    future::poll_fn,
    io,
    pin::Pin,
    task::{Context, Poll, ready},
};

fn protocol(message: &'static str) -> FlowError {
    FlowError::new(FlowErrorKind::Protocol, message)
}

/// Sends the UDP request on a fresh connection and waits for the answer.
pub(crate) async fn open(conn: Conn) -> Result<DatagramSession, FlowError> {
    let Conn {
        mut writer,
        mut reader,
    } = conn;
    let io_error = |e: io::Error| FlowError::new(FlowErrorKind::Io, e);
    poll_fn(|cx| writer.poll_ready(cx))
        .await
        .map_err(io_error)?;
    writer
        .push(&request::bare(request::CMD_UDP), Unit::Datagram)
        .map_err(io_error)?;
    poll_fn(|cx| writer.poll_flush(cx))
        .await
        .map_err(io_error)?;
    let first = match poll_fn(|cx| reader.poll_frame(cx)).await {
        Ok(Frame::Data(buf)) => buf,
        Ok(Frame::End) => return Err(protocol("the server ended the UDP session at once")),
        Err(e) if e.kind() == io::ErrorKind::InvalidData => {
            // An answer that fails authentication was sealed with another
            // PSK: this outbound's key is wrong.
            let wrong_key = e
                .get_ref()
                .and_then(|e| e.downcast_ref::<RecordError>())
                .is_some_and(|e| *e == RecordError::Authentication);
            let kind = if wrong_key {
                FlowErrorKind::Auth
            } else {
                FlowErrorKind::Protocol
            };
            return Err(FlowError::new(kind, e));
        }
        Err(e) => return Err(io_error(e)),
    };
    let (reply, used) =
        request::reply(first.as_slice()).ok_or_else(|| protocol("invalid Snell answer"))?;
    match reply {
        Reply::Tunnel => {}
        Reply::Error(e) => return Err(FlowError::new(FlowErrorKind::Rejected, e)),
        Reply::Pong => return Err(protocol("unexpected pong")),
    }
    // Anything after the answer byte would be a datagram; no server sends one.
    if first.as_slice().len() > used {
        return Err(protocol("data after the UDP answer"));
    }
    Ok(DatagramSession {
        recv: Box::pin(UdpRecv {
            reader,
            ended: false,
        }),
        send: Box::pin(UdpSend {
            writer,
            scratch: Vec::new(),
            closed: false,
        }),
    })
}

struct UdpSend {
    writer: Writer,
    scratch: Vec<u8>,
    closed: bool,
}

impl SendDatagrams for UdpSend {
    fn headroom(&self) -> usize {
        0
    }
    fn tailroom(&self) -> usize {
        0
    }
    fn poll_ready(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if self.closed {
            return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
        }
        self.writer.poll_ready(cx)
    }
    fn start_send(mut self: Pin<&mut Self>, packet: Datagram) -> io::Result<()> {
        if self.closed {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        let this = &mut *self;
        let header = request::datagram_header_len(&packet.peer);
        let payload = packet.payload.as_slice();
        // Datagrams that do not fit one record are dropped, like any UDP
        // datagram too large for the path.
        if header + payload.len() > this.writer.wire().max_payload() {
            return Ok(());
        }
        this.scratch.clear();
        this.scratch.resize(header, 0);
        request::datagram_header(&packet.peer, &mut this.scratch);
        this.scratch.extend_from_slice(payload);
        this.writer.push(&this.scratch, Unit::Datagram)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.writer.poll_flush(cx)
    }
    fn poll_close(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if !self.closed {
            ready!(self.writer.poll_ready(cx))?;
            self.writer.push(&[], Unit::End)?;
            self.closed = true;
        }
        self.writer.poll_flush(cx)
    }
}

struct UdpRecv {
    reader: Reader,
    ended: bool,
}

impl RecvDatagrams for UdpRecv {
    fn poll_recv(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<io::Result<Option<Datagram>>> {
        if self.ended {
            return Poll::Ready(Ok(None));
        }
        loop {
            match ready!(self.reader.poll_frame(cx))? {
                Frame::End => {
                    self.ended = true;
                    return Poll::Ready(Ok(None));
                }
                Frame::Data(mut payload) => match request::downstream(payload.as_slice()) {
                    Some(Downstream::Datagram { peer, offset }) => {
                        payload.advance(offset);
                        return Poll::Ready(Ok(Some(Datagram {
                            peer: Target::Socket(peer),
                            payload,
                        })));
                    }
                    Some(Downstream::Ignored) => continue,
                    None => {
                        return Poll::Ready(Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "malformed Snell datagram",
                        )));
                    }
                },
            }
        }
    }
    fn set_alloc_hint(mut self: Pin<&mut Self>, hint: AllocHint) {
        self.reader.set_hint(hint);
    }
}
