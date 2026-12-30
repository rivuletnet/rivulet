//! Apple's UDP batch path for outbound QUIC sockets.
use crate::batch_udp::BatchUdp;
use quinn::udp::Transmit;
use quinn_udp::{BATCH_SIZE, RecvMeta, UdpSocketState};
use rivulet_core::component::DirectUdp;
use socket2::SockAddr;
use std::{
    io::{self, IoSliceMut},
    ops::Range,
    os::fd::{AsRawFd, RawFd},
    ptr,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Poll, ready},
};
use tokio::{io::Interest, net::UdpSocket};

type SendBatch = unsafe extern "C" fn(RawFd, *const Message, libc::c_uint, libc::c_int) -> isize;

static API: OnceLock<Option<SendBatch>> = OnceLock::new();
static FALLBACK: Fallback = Fallback(AtomicBool::new(false));

fn forced_off(value: Option<&std::ffi::OsStr>) -> bool {
    value.is_some_and(|value| value == "1")
}

fn api() -> Option<SendBatch> {
    *API.get_or_init(|| {
        if forced_off(std::env::var_os("RIVULET_NO_SENDMSG_X").as_deref()) {
            return None;
        }
        // SAFETY: dlsym reads these NUL-terminated names from loaded libraries.
        let (send, recv) = unsafe {
            (
                libc::dlsym(libc::RTLD_DEFAULT, c"sendmsg_x".as_ptr()),
                libc::dlsym(libc::RTLD_DEFAULT, c"recvmsg_x".as_ptr()),
            )
        };
        if send.is_null() || recv.is_null() {
            return None;
        }
        // SAFETY: the resolved sendmsg_x symbol has the SendBatch ABI.
        Some(unsafe { std::mem::transmute::<*mut libc::c_void, SendBatch>(send) })
    })
}

struct Fallback(AtomicBool);

impl Fallback {
    fn active(&self) -> bool {
        !self.0.load(Ordering::Relaxed)
    }

    fn disable(&self, report: impl FnOnce()) {
        if !self.0.swap(true, Ordering::Relaxed) {
            report();
        }
    }
}

pub(super) fn fallbacks() -> u64 {
    u64::from(!FALLBACK.active())
}

pub(super) struct Socket {
    egress: Arc<dyn DirectUdp>,
    connected: bool,
    fast: Option<Fast>,
}

struct Fast {
    send: SendBatch,
    recv: UdpSocketState,
    pending: Mutex<Received>,
}

impl Socket {
    pub(super) fn new(batch: &BatchUdp, egress: Arc<dyn DirectUdp>) -> Self {
        let socket = batch.io();
        let fast = api().filter(|_| FALLBACK.active()).and_then(|send| {
            let recv = match UdpSocketState::new(socket.into()) {
                Ok(recv) => recv,
                Err(error) => {
                    fallback(&*egress, "initialization", &error);
                    return None;
                }
            };
            // SAFETY: both APIs were resolved at runtime. The caller only uses
            // this state for receives and keeps the original state for fallback.
            unsafe { recv.set_apple_fast_path() };
            Some(Fast {
                send,
                recv,
                pending: Mutex::default(),
            })
        });
        Self {
            egress,
            connected: socket.peer_addr().is_ok(),
            fast,
        }
    }

    pub(super) fn max_segments(&self) -> usize {
        if self.fast.is_some() && FALLBACK.active() {
            BATCH_SIZE
        } else {
            1
        }
    }

    pub(super) fn try_send(&self, socket: &UdpSocket, transmit: &Transmit<'_>) -> io::Result<()> {
        socket.try_io(Interest::WRITABLE, || {
            let fd = socket.as_raw_fd();
            let destination = (!self.connected).then(|| SockAddr::from(transmit.destination));
            let control = transmit.ecn.map(|ecn| Ecn::new(transmit, ecn as _));
            let header = SendHeader {
                destination: destination.as_ref(),
                control: control.as_ref(),
            };
            let Some(segment) = transmit.segment_size else {
                return header.send_one(fd, transmit.contents);
            };
            let batch = self
                .fast
                .as_ref()
                .map(|fast| move |data: &[u8]| header.send_batch(fd, fast.send, data, segment));
            send_segmented(
                transmit.contents,
                segment,
                &FALLBACK,
                batch,
                |data| header.send_one(fd, data),
                |error| report(&*self.egress, "sendmsg_x", error),
            )
        })
    }

    pub(super) fn poll_recv(
        &self,
        batch: &BatchUdp,
        cx: &mut Context<'_>,
        buffers: &mut [IoSliceMut<'_>],
        meta: &mut [RecvMeta],
    ) -> Poll<io::Result<usize>> {
        if buffers.is_empty() {
            return Poll::Ready(Ok(0));
        }
        if let Some(fast) = &self.fast {
            let mut pending = fast.pending.lock().unwrap();
            if pending.pop(&mut buffers[0], &mut meta[0]) {
                return Poll::Ready(Ok(1));
            }
            if FALLBACK.active() {
                let received = ready!(batch.poll_recv_with(cx, |socket| {
                    if !FALLBACK.active() {
                        return Ok(0);
                    }
                    match pending.fill(&fast.recv, socket, &mut buffers[0]) {
                        Ok(n) => Ok(n),
                        Err(e)
                            if e.kind() == io::ErrorKind::WouldBlock
                                || crate::batch_udp::socket_is_dead(&e) =>
                        {
                            Err(e)
                        }
                        Err(e) => {
                            fallback(&*self.egress, "recvmsg_x", &e);
                            Ok(0)
                        }
                    }
                }))?;
                if received > 0 {
                    meta[0] = pending.meta[0];
                    meta[0].len = meta[0].len.min(buffers[0].len());
                    meta[0].stride = meta[0].len;
                    return Poll::Ready(Ok(1));
                }
            }
        }
        batch.poll_recv_meta(cx, buffers, meta)
    }
}

fn report(egress: &dyn DirectUdp, operation: &str, error: &io::Error) {
    tracing::warn!("QUIC UDP batching disabled after {operation} failed: {error}");
    egress.batch_disabled(rivulet_core::component::BatchFallback {
        socket: rivulet_core::component::BatchSocket::Quic,
        interface: None,
        operation: operation.into(),
        error: error.to_string(),
    });
}

fn fallback(egress: &dyn DirectUdp, operation: &str, error: &io::Error) {
    FALLBACK.disable(|| report(egress, operation, error));
}

// Quinn 0.11 supplies one receive buffer on Apple. Keep the excess
// datagrams and their individual ECN/address metadata for subsequent polls.
#[derive(Default)]
struct Received {
    bytes: Vec<u8>,
    width: usize,
    meta: [RecvMeta; BATCH_SIZE],
    records: Range<usize>,
}

impl Received {
    fn fill(
        &mut self,
        state: &UdpSocketState,
        socket: &UdpSocket,
        first: &mut [u8],
    ) -> io::Result<usize> {
        self.width = first.len();
        self.bytes.resize(self.width * (BATCH_SIZE - 1), 0);
        let mut buffers = std::iter::once(first).chain(self.bytes.chunks_exact_mut(self.width));
        let mut buffers: [IoSliceMut<'_>; BATCH_SIZE] =
            std::array::from_fn(|_| IoSliceMut::new(buffers.next().unwrap()));
        let n = state.recv(socket.into(), &mut buffers, &mut self.meta)?;
        self.records = 1..n;
        Ok(n)
    }

    fn pop(&mut self, buf: &mut [u8], meta: &mut RecvMeta) -> bool {
        let Some(index) = self.records.next() else {
            return false;
        };
        let mut packet = self.meta[index];
        let len = packet.len.min(buf.len()).min(self.width);
        let start = (index - 1) * self.width;
        buf[..len].copy_from_slice(&self.bytes[start..start + len]);
        packet.len = len;
        packet.stride = len;
        *meta = packet;
        true
    }
}

fn send_segmented(
    data: &[u8],
    segment: usize,
    fallback: &Fallback,
    mut batch: Option<impl FnMut(&[u8]) -> io::Result<usize>>,
    mut one: impl FnMut(&[u8]) -> io::Result<()>,
    report: impl FnOnce(&io::Error),
) -> io::Result<()> {
    let mut remaining = data;
    let mut failure = None;
    while let Some(send) = &mut batch
        && fallback.active()
        && remaining.len() > segment
    {
        match send(remaining) {
            Ok(0) => {
                failure = Some(io::ErrorKind::WriteZero.into());
                break;
            }
            Ok(n) => remaining = &remaining[(n * segment).min(remaining.len())..],
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                return send_result(e, remaining.len() < data.len());
            }
            Err(e) if crate::batch_udp::socket_is_dead(&e) => return Err(e),
            Err(e) => {
                failure = Some(e);
                break;
            }
        }
    }
    if let Some(error) = failure {
        fallback.disable(|| report(&error));
    }
    let sent_prefix = remaining.len() < data.len();
    for (i, packet) in remaining.chunks(segment).enumerate() {
        if let Err(e) = one(packet) {
            return send_result(e, sent_prefix || i > 0);
        }
    }
    Ok(())
}

fn send_result(error: io::Error, sent_prefix: bool) -> io::Result<()> {
    // Quinn retries the entire transmit on WouldBlock. Once any packet went
    // out, leave recovery of a blocked tail to QUIC's loss detection.
    if sent_prefix && error.kind() == io::ErrorKind::WouldBlock {
        Ok(())
    } else {
        Err(error)
    }
}

// Darwin's msghdr_x appends a payload length to msghdr.
#[repr(C)]
struct Message {
    header: libc::msghdr,
    len: usize,
}

#[repr(C)]
struct Ecn {
    header: libc::cmsghdr,
    value: libc::c_int,
}

impl Ecn {
    fn new(transmit: &Transmit<'_>, value: libc::c_int) -> Self {
        let (cmsg_level, cmsg_type) = if transmit.destination.ip().to_canonical().is_ipv4() {
            (libc::IPPROTO_IP, libc::IP_TOS)
        } else {
            (libc::IPPROTO_IPV6, libc::IPV6_TCLASS)
        };
        Self {
            header: libc::cmsghdr {
                cmsg_len: size_of::<Self>() as _,
                cmsg_level,
                cmsg_type,
            },
            value,
        }
    }
}

#[derive(Clone, Copy)]
struct SendHeader<'a> {
    destination: Option<&'a SockAddr>,
    control: Option<&'a Ecn>,
}

impl SendHeader<'_> {
    fn header(self, iov: *mut libc::iovec) -> libc::msghdr {
        let (msg_name, msg_namelen) = match self.destination {
            Some(addr) => (addr.as_ptr().cast_mut().cast(), addr.len()),
            None => (ptr::null_mut(), 0),
        };
        let (msg_control, msg_controllen) = match self.control {
            Some(ecn) => (ptr::from_ref(ecn).cast_mut().cast(), size_of::<Ecn>() as _),
            None => (ptr::null_mut(), 0),
        };
        libc::msghdr {
            msg_name,
            msg_namelen,
            msg_iov: iov,
            msg_iovlen: 1,
            msg_control,
            msg_controllen,
            msg_flags: 0,
        }
    }

    fn send_one(self, fd: RawFd, data: &[u8]) -> io::Result<()> {
        let mut iov = iovec(data);
        let header = self.header(&mut iov);
        // SAFETY: the live socket, header, iovec and their referenced data
        // remain valid for the syscall, which only reads them.
        retry(|| unsafe { libc::sendmsg(fd, &header, 0) }).map(|_| ())
    }

    fn send_batch(
        self,
        fd: RawFd,
        send: SendBatch,
        data: &[u8],
        segment: usize,
    ) -> io::Result<usize> {
        let mut iovs: [libc::iovec; BATCH_SIZE] = std::array::from_fn(|_| iovec(&[]));
        let mut messages = std::array::from_fn::<_, BATCH_SIZE, _>(|_| Message {
            header: self.header(ptr::null_mut()),
            len: 0,
        });
        let mut count = 0;
        for ((iov, message), packet) in iovs.iter_mut().zip(&mut messages).zip(data.chunks(segment))
        {
            *iov = iovec(packet);
            message.header.msg_iov = iov;
            message.len = packet.len();
            count += 1;
        }
        // SAFETY: the live socket, headers, iovecs and their referenced data
        // remain valid for the syscall, which only reads them.
        retry(|| unsafe { send(fd, messages.as_ptr(), count, 0) })
    }
}

fn iovec(data: &[u8]) -> libc::iovec {
    libc::iovec {
        iov_base: data.as_ptr().cast_mut().cast(),
        iov_len: data.len(),
    }
}

fn retry(mut syscall: impl FnMut() -> isize) -> io::Result<usize> {
    loop {
        let count = syscall();
        if count >= 0 {
            return Ok(count as usize);
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::EgressPolicy;
    use std::{cell::Cell, ffi::OsStr};

    #[test]
    fn only_one_disables_batching() {
        assert!(forced_off(Some(OsStr::new("1"))));
        for value in [None, Some(OsStr::new("0")), Some(OsStr::new("true"))] {
            assert!(!forced_off(value));
        }
        if forced_off(std::env::var_os("RIVULET_NO_SENDMSG_X").as_deref()) {
            assert!(api().is_none());
            assert_eq!(fallbacks(), 0);
        }
    }

    #[test]
    fn partial_send_falls_back_for_only_the_remaining_packets() {
        let fallback = Fallback(AtomicBool::new(false));
        let batch_calls = Cell::new(0);
        let warnings = Cell::new(0);
        let mut sent = Vec::new();
        let mut send = |data: &[u8]| {
            let call = batch_calls.get();
            batch_calls.set(call + 1);
            match call {
                0 => {
                    assert_eq!(data, b"abCDefg");
                    Ok(1)
                }
                1 => {
                    assert_eq!(data, b"CDefg");
                    Err(io::Error::from_raw_os_error(libc::ENOSYS))
                }
                _ => panic!("batch API called after fallback"),
            }
        };
        for bytes in [b"abCDefg".as_slice(), b"hij"] {
            send_segmented(
                bytes,
                2,
                &fallback,
                Some(&mut send),
                |packet| {
                    sent.push(packet.to_vec());
                    Ok(())
                },
                |_| warnings.set(warnings.get() + 1),
            )
            .unwrap();
        }
        assert_eq!(sent, [b"CD".as_slice(), b"ef", b"g", b"hi", b"j"]);
        assert_eq!(warnings.get(), 1);
        assert!(!fallback.active());
    }

    #[test]
    fn only_an_unstarted_send_reports_backpressure() {
        for partial in [false, true] {
            let fallback = Fallback(AtomicBool::new(false));
            let mut first = partial;
            let result = send_segmented(
                b"123",
                1,
                &fallback,
                Some(|_: &[u8]| {
                    if std::mem::take(&mut first) {
                        Ok(1)
                    } else {
                        Err(io::ErrorKind::WouldBlock.into())
                    }
                }),
                |_| unreachable!(),
                |_| unreachable!(),
            );
            if partial {
                assert!(result.is_ok());
            } else {
                assert_eq!(result.unwrap_err().kind(), io::ErrorKind::WouldBlock);
            }
            assert!(fallback.active());
        }
    }

    fn queued_datagrams(socket: &UdpSocket) -> libc::c_int {
        // macOS <sys/socket.h>, not exported by the libc crate.
        const SO_NUMRCVPKT: libc::c_int = 0x1112;
        let mut count: libc::c_int = 0;
        let mut len = size_of_val(&count) as libc::socklen_t;
        // SAFETY: the socket stays open and count is writable for len bytes.
        let result = unsafe {
            libc::getsockopt(
                socket.as_raw_fd(),
                libc::SOL_SOCKET,
                SO_NUMRCVPKT,
                ptr::from_mut(&mut count).cast(),
                &mut len,
            )
        };
        assert_eq!(result, 0, "{}", io::Error::last_os_error());
        count
    }

    #[tokio::test]
    async fn datagrams_keep_their_boundaries_addresses_and_ecn() {
        for (loopback, connected) in [
            ("127.0.0.1:0", true),
            ("127.0.0.1:0", false),
            ("[::1]:0", true),
        ] {
            let from = std::net::UdpSocket::bind(loopback).unwrap();
            let to = std::net::UdpSocket::bind(loopback).unwrap();
            let destination = to.local_addr().unwrap();
            if connected {
                from.connect(destination).unwrap();
                to.connect(from.local_addr().unwrap()).unwrap();
            }
            let sender = BatchUdp::new(from).unwrap();
            let receiver = BatchUdp::new(to).unwrap();
            let tx = Socket::new(&sender, Arc::new(EgressPolicy::default()));
            let rx = Socket::new(&receiver, Arc::new(EgressPolicy::default()));
            let expected_limit = if api().is_some() { BATCH_SIZE } else { 1 };
            assert_eq!(tx.max_segments(), expected_limit);
            sender.writable().await.unwrap();
            tx.try_send(
                sender.io(),
                &Transmit {
                    destination,
                    contents: b"abCDefg",
                    segment_size: Some(2),
                    ecn: Some(quinn::udp::EcnCodepoint::Ect0),
                    src_ip: None,
                },
            )
            .unwrap();

            // A successful send does not imply that the loopback interface
            // has delivered every packet to recvmsg_x yet.
            if rx.fast.is_some() {
                tokio::time::timeout(std::time::Duration::from_secs(1), async {
                    while queued_datagrams(receiver.io()) < 4 {
                        tokio::time::sleep(std::time::Duration::from_millis(1)).await;
                    }
                })
                .await
                .expect("four loopback datagrams queued for the batch read");
            }
            for (index, packet) in [b"ab".as_slice(), b"CD", b"ef", b"g"]
                .into_iter()
                .enumerate()
            {
                let mut bytes = [0; 128];
                let mut meta = [RecvMeta::default()];
                let receive = std::future::poll_fn(|cx| {
                    rx.poll_recv(&receiver, cx, &mut [IoSliceMut::new(&mut bytes)], &mut meta)
                });
                assert_eq!(
                    tokio::time::timeout(std::time::Duration::from_secs(1), receive)
                        .await
                        .unwrap()
                        .unwrap(),
                    1
                );
                assert_eq!(meta[0].addr, sender.local_addr().unwrap());
                assert_eq!(meta[0].dst_ip, Some(destination.ip()));
                assert_eq!(meta[0].ecn, Some(quinn_udp::EcnCodepoint::Ect0));
                assert_eq!(meta[0].stride, packet.len());
                assert_eq!(&bytes[..meta[0].len], packet);
                if let Some(fast) = &rx.fast {
                    assert_eq!(fast.pending.lock().unwrap().records.len(), 3 - index);
                }
            }
            assert_eq!(fallbacks(), 0);
        }
    }
}
