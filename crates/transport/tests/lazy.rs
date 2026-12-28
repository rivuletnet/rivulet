//! The lazy handshake over an in-memory stream, with a toy transport: the
//! request is `REQ <n>:` and `n` bytes of early data (at most 4), each
//! later chunk goes in a `|` frame, and the server answers `OK\n` or `NO\n`.
use rivulet_core::{
    buf::{Buf, BufPool},
    compat,
    stream::{Duplex, RecvStream, SendStream},
};
use rivulet_transport::lazy::{self, DELAY, Handshake, Response};
use std::{future::poll_fn, io, pin::Pin, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, DuplexStream},
    time::{Instant, timeout},
};

const EARLY: usize = 4;

struct Toy {
    pool: BufPool,
}
impl Handshake for Toy {
    fn request(&mut self, early: Option<Buf>) -> io::Result<Vec<Buf>> {
        let early = early.map(|b| b.as_slice().to_vec()).unwrap_or_default();
        let (now, rest) = early.split_at(early.len().min(EARLY));
        let mut request = self.pool.allocate(0, 16 + now.len(), 0);
        request.append(format!("REQ {}:", now.len()).as_bytes());
        request.append(now);
        let mut out = vec![request];
        if !rest.is_empty() {
            let mut buf = self.pool.allocate(1, rest.len(), 0);
            buf.append(rest);
            out.push(self.encode(buf)?);
        }
        Ok(out)
    }
    fn encode(&mut self, mut data: Buf) -> io::Result<Buf> {
        assert!(data.prepend(b"|"), "headroom reserved");
        Ok(data)
    }
    fn headroom(&self) -> usize {
        1
    }
}
struct Answer;
impl Response for Answer {
    fn parse(&mut self, received: &[u8]) -> io::Result<Option<usize>> {
        if received.len() < 3 {
            return Ok(None);
        }
        match &received[..3] {
            b"OK\n" => Ok(Some(3)),
            _ => Err(io::Error::new(io::ErrorKind::PermissionDenied, "refused")),
        }
    }
}

fn pair() -> (Duplex, DuplexStream, BufPool) {
    let pool = BufPool::new(1 << 16);
    let (ours, theirs) = tokio::io::duplex(1 << 16);
    let lower = compat::from_tokio(ours, pool.clone());
    let lazy = lazy::connect(lower, Toy { pool: pool.clone() }, Answer, pool.clone());
    (lazy, theirs, pool)
}

async fn write(send: &mut Pin<Box<dyn SendStream>>, pool: &BufPool, data: &[u8]) -> io::Result<()> {
    let mut buf = pool.allocate(send.headroom(), data.len(), send.tailroom());
    buf.append(data);
    poll_fn(|cx| send.as_mut().poll_ready(cx)).await?;
    send.as_mut().start_send(buf)?;
    poll_fn(|cx| send.as_mut().poll_flush(cx)).await
}

async fn read(recv: &mut Pin<Box<dyn RecvStream>>) -> io::Result<Option<Vec<u8>>> {
    Ok(poll_fn(|cx| recv.as_mut().poll_recv(cx))
        .await?
        .map(|b| b.as_slice().to_vec()))
}

async fn expect(peer: &mut DuplexStream, wanted: &[u8]) {
    let mut got = vec![0; wanted.len()];
    timeout(Duration::from_secs(1), peer.read_exact(&mut got))
        .await
        .expect("server got the bytes")
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&got),
        String::from_utf8_lossy(wanted)
    );
}

#[tokio::test(start_paused = true)]
async fn first_write_carries_early_data() {
    let (Duplex { mut recv, mut send }, mut peer, pool) = pair();
    // Nothing goes out before the first write, however long it takes.
    tokio::time::sleep(Duration::from_secs(1)).await;
    write(&mut send, &pool, b"hello").await.unwrap();
    expect(&mut peer, b"REQ 4:hell|o").await;
    write(&mut send, &pool, b"more").await.unwrap();
    expect(&mut peer, b"|more").await;
    // The response arrives with data in the same chunk; data follows.
    peer.write_all(b"OK\nfirst").await.unwrap();
    assert_eq!(read(&mut recv).await.unwrap().unwrap(), b"first");
    peer.write_all(b"second").await.unwrap();
    assert_eq!(read(&mut recv).await.unwrap().unwrap(), b"second");
    poll_fn(|cx| send.as_mut().poll_close(cx)).await.unwrap();
    let mut rest = Vec::new();
    peer.read_to_end(&mut rest).await.unwrap();
    assert!(rest.is_empty());
    drop(peer);
    assert_eq!(read(&mut recv).await.unwrap(), None);
}

#[tokio::test(start_paused = true)]
async fn quiet_application_sends_the_request_after_the_delay() {
    let (Duplex { mut recv, send }, mut peer, _pool) = pair();
    let start = Instant::now();
    let reading = tokio::spawn(async move { read(&mut recv).await });
    expect(&mut peer, b"REQ 0:").await;
    assert_eq!(start.elapsed(), DELAY);
    // The response comes in pieces.
    peer.write_all(b"O").await.unwrap();
    tokio::task::yield_now().await;
    peer.write_all(b"K\nserver first").await.unwrap();
    assert_eq!(reading.await.unwrap().unwrap().unwrap(), b"server first");
    drop(send);
}

#[tokio::test(start_paused = true)]
async fn a_write_within_the_delay_still_carries_early_data() {
    let (Duplex { mut recv, mut send }, mut peer, pool) = pair();
    let reading = tokio::spawn(async move { read(&mut recv).await });
    tokio::time::sleep(DELAY / 2).await;
    write(&mut send, &pool, b"ab").await.unwrap();
    expect(&mut peer, b"REQ 2:ab").await;
    tokio::time::sleep(DELAY * 2).await;
    peer.write_all(b"OK\n!").await.unwrap();
    assert_eq!(reading.await.unwrap().unwrap().unwrap(), b"!");
}

#[tokio::test(start_paused = true)]
async fn close_before_any_write_sends_the_request_alone() {
    let (Duplex { recv, mut send }, mut peer, _pool) = pair();
    poll_fn(|cx| send.as_mut().poll_close(cx)).await.unwrap();
    let mut all = Vec::new();
    peer.read_to_end(&mut all).await.unwrap();
    assert_eq!(all, b"REQ 0:");
    drop(recv);
}

#[tokio::test(start_paused = true)]
async fn refused_handshake_fails_both_halves() {
    let (Duplex { mut recv, mut send }, mut peer, pool) = pair();
    write(&mut send, &pool, b"x").await.unwrap();
    expect(&mut peer, b"REQ 1:x").await;
    peer.write_all(b"NO\n").await.unwrap();
    let error = read(&mut recv).await.unwrap_err();
    assert!(lazy::is_rejection(&error), "{error}");
    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    let again = read(&mut recv).await.unwrap_err();
    assert!(lazy::is_rejection(&again));
    let write_error = write(&mut send, &pool, b"y").await.unwrap_err();
    assert!(lazy::is_rejection(&write_error), "{write_error}");
}

#[tokio::test(start_paused = true)]
async fn close_without_an_answer_is_a_rejection() {
    let (Duplex { mut recv, mut send }, mut peer, pool) = pair();
    write(&mut send, &pool, b"x").await.unwrap();
    expect(&mut peer, b"REQ 1:x").await;
    drop(peer);
    let error = read(&mut recv).await.unwrap_err();
    assert!(lazy::is_rejection(&error));
    assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
}

#[tokio::test(start_paused = true)]
async fn oversized_response_is_a_rejection() {
    struct Endless;
    impl Response for Endless {
        fn parse(&mut self, _: &[u8]) -> io::Result<Option<usize>> {
            Ok(None)
        }
        fn limit(&self) -> usize {
            8
        }
    }
    let pool = BufPool::new(1 << 16);
    let (ours, mut peer) = tokio::io::duplex(1 << 16);
    let lower = compat::from_tokio(ours, pool.clone());
    let Duplex { mut recv, mut send } =
        lazy::connect(lower, Toy { pool: pool.clone() }, Endless, pool.clone());
    write(&mut send, &pool, b"x").await.unwrap();
    peer.write_all(b"0123456789").await.unwrap();
    let error = read(&mut recv).await.unwrap_err();
    assert!(lazy::is_rejection(&error));
}

#[tokio::test(start_paused = true)]
async fn nothing_is_sent_after_the_send_half_is_dropped() {
    let (Duplex { mut recv, send }, mut peer, _pool) = pair();
    drop(send);
    // The quiet receive half has no send half to send the request with.
    let reading = timeout(DELAY * 5, read(&mut recv)).await;
    assert!(reading.is_err(), "still waiting for the server");
    let mut byte = [0; 1];
    assert!(
        timeout(DELAY * 5, peer.read(&mut byte)).await.is_err(),
        "no request went out"
    );
}
