use super::*;
use rivulet_core::compat;
use std::{
    pin::pin,
    task::{Context, Waker},
    time::Duration,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream, duplex};
use tokio::time::timeout;

fn pair(capacity: usize) -> (Tcp, DuplexStream) {
    let pool = BufPool::new(64 << 10);
    let (io, peer) = duplex(capacity);
    let tcp = Tcp::new(
        compat::from_tokio(io, pool.clone()),
        pool,
        &Psk(Zeroizing::new([0; 32])),
        [1, 2, 3, 4],
        12,
    )
    .unwrap();
    (tcp, peer)
}

fn packet() -> Vec<u8> {
    let mut data = vec![1, 2, 3, 4, 0x80, 0, 0, 0, 0, 0, 0, 6];
    data.extend(0..17);
    data
}

// Independent AES-128 sample for a zero PSK and the sealed prefix 00..0f.
fn wire() -> Vec<u8> {
    let mut record = vec![
        23, 3, 3, 0, 29, 0x90, 0xbb, 0x91, 0x04, 0x8f, 0x24, 0xaf, 0x37, 0x61, 0x93, 0x00, 0xef,
    ];
    record.extend(0..17);
    record
}

fn flight(hello: usize) -> Vec<u8> {
    let mut bytes = vec![22, 3, 3];
    bytes.extend((hello as u16).to_be_bytes());
    bytes.resize(TLS_HEADER + hello, 7);
    bytes.extend(CCS);
    bytes
}

fn exchange() -> (Exchange, DuplexStream) {
    let pool = BufPool::new(64 << 10);
    let (io, peer) = duplex(4096);
    (
        Exchange::new(compat::from_tokio(io, pool.clone()), pool),
        peer,
    )
}

#[tokio::test]
async fn reply_can_end_exactly_at_the_window_inside_a_record() {
    let (mut client, mut peer) = exchange();
    let mut bytes = flight(1299);
    bytes.extend([23, 3, 3, 0, 24]);
    bytes.extend([1; 24]);
    bytes.extend([23, 3, 3, 0x11, 0x30]);
    bytes.extend([2; 56]);
    assert_eq!(bytes.len(), 1400);
    peer.write_all(&bytes).await.unwrap();
    let (hello, reply) = timeout(Duration::from_secs(2), answer(&mut client))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&client.buffered()[hello], &[7; 1299]);
    assert_eq!(&client.buffered()[reply], &[2; 56]);
}

#[tokio::test]
async fn short_reply_leaves_the_next_record_buffered() {
    let (mut client, mut peer) = exchange();
    let mut bytes = flight(1200);
    bytes.extend([23, 3, 3, 0, 56]);
    bytes.extend([3; 56]);
    bytes.extend(wire());
    peer.write_all(&bytes).await.unwrap();
    let (_, reply) = answer(&mut client).await.unwrap();
    assert_eq!(&client.buffered()[reply.clone()], &[3; 56]);
    assert_eq!(&client.buffered()[reply.end..], wire());
}

#[tokio::test]
async fn rejects_bad_server_flights_before_reading_their_tails() {
    let mut wrong_ccs = flight(1200);
    *wrong_ccs.last_mut().unwrap() = 0;
    let mut too_late = flight(1300);
    too_late.extend([23, 3, 3, 0, 24]);
    for bytes in [
        wrong_ccs,
        too_late,
        vec![22, 3, 3, 0xff, 0xff],
        vec![23, 3, 3, 0, 10],
    ] {
        let (mut client, mut peer) = exchange();
        peer.write_all(&bytes).await.unwrap();
        peer.shutdown().await.unwrap();
        assert_eq!(
            answer(&mut client).await.unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }
}

#[tokio::test]
async fn every_cancelled_read_preserves_the_prefix_and_following_records() {
    let (mut tcp, mut peer) = pair(4096);
    let mut buf = [0; 64];
    let mut other = wire();
    other[TLS_HEADER] ^= 1;
    // Finish the handshake record, then a random filler record, then
    // the first packet a byte at a time, giving up on each pending read.
    let bytes = [wire(), other, wire()].concat();
    for byte in &bytes[..bytes.len() - 1] {
        peer.write_all(&[*byte]).await.unwrap();
        let mut next = pin!(tcp.recv(&mut buf));
        assert!(
            next.as_mut()
                .poll(&mut Context::from_waker(Waker::noop()))
                .is_pending()
        );
    }
    peer.write_all(&[&bytes[bytes.len() - 1..], &wire()].concat())
        .await
        .unwrap();
    peer.shutdown().await.unwrap();
    for _ in 0..2 {
        let n = tcp.recv(&mut buf).await.unwrap();
        assert_eq!(&buf[..n], packet());
    }
    assert_eq!(
        tcp.recv(&mut buf).await.unwrap_err().kind(),
        io::ErrorKind::UnexpectedEof
    );
}

#[tokio::test]
async fn cancelling_a_backpressured_send_does_not_put_it_on_the_wire() {
    let (mut tcp, mut peer) = pair(1);
    let count = tcp.send.max_capacity();
    for _ in 0..count {
        tcp.send(&packet()).await.unwrap();
    }
    let mut cancelled = packet();
    cancelled[12] ^= 1;
    {
        let mut next = pin!(tcp.send(&cancelled));
        assert!(
            next.as_mut()
                .poll(&mut Context::from_waker(Waker::noop()))
                .is_pending()
        );
    }
    let expected = wire().repeat(count + 1);
    let mut got = vec![0; expected.len()];
    timeout(Duration::from_secs(2), async {
        let data = packet();
        tokio::try_join!(tcp.send(&data), peer.read_exact(&mut got)).unwrap();
    })
    .await
    .unwrap();
    assert_eq!(got, expected);
}

#[tokio::test]
async fn bounds_and_truncation() {
    for (bytes, kind) in [
        (vec![23, 3, 3, 0xff, 0xff], io::ErrorKind::InvalidData),
        (vec![23, 3, 3, 0, 0], io::ErrorKind::InvalidData),
        (vec![23, 3, 1, 0, 1], io::ErrorKind::InvalidData),
        (vec![22, 3, 3, 0, 1], io::ErrorKind::InvalidData),
        (vec![23, 3, 3, 0], io::ErrorKind::UnexpectedEof),
        (vec![23, 3, 3, 0, 2, 1], io::ErrorKind::UnexpectedEof),
        ([wire(), wire()].concat(), io::ErrorKind::InvalidInput),
    ] {
        let (mut tcp, mut peer) = pair(1024);
        peer.write_all(&bytes).await.unwrap();
        peer.shutdown().await.unwrap();
        assert_eq!(tcp.recv(&mut [0; 28]).await.unwrap_err().kind(), kind);
    }
    let (mut tcp, _peer) = pair(1024);
    let mut wrong_path = packet();
    wrong_path[4] = 0x81;
    let mut wrong_phase = packet();
    wrong_phase[4] = 0;
    let mut wrong_session = packet();
    wrong_session[0] ^= 1;
    for data in [
        vec![],
        vec![0; 28],
        vec![0; MAX_RECORD + 1],
        wrong_path,
        wrong_phase,
        wrong_session,
    ] {
        assert_eq!(
            tcp.send(&data).await.unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
    }
}

#[tokio::test]
async fn dropping_tcp_stops_a_blocked_writer() {
    let (mut tcp, mut peer) = pair(1);
    tcp.send(&packet()).await.unwrap();
    assert_eq!(peer.read_u8().await.unwrap(), DATA);
    drop(tcp);
    let mut rest = Vec::new();
    timeout(Duration::from_secs(2), peer.read_to_end(&mut rest))
        .await
        .unwrap()
        .unwrap();
    assert!(rest.len() < wire().len() - 1);
}

#[tokio::test]
async fn coalesced_short_records_keep_independent_masks() {
    let pool = BufPool::new(64 << 10);
    let (io, mut peer) = duplex(4096);
    let mut tcp = Tcp::new(
        compat::from_tokio(io, pool.clone()),
        pool,
        &Psk(Zeroizing::new([0; 32])),
        [1, 2, 3, 4],
        8,
    )
    .unwrap();
    let mut short = packet();
    short.drain(5..9);
    tcp.send(&short).await.unwrap();
    let mut record = vec![0; 30];
    peer.read_exact(&mut record).await.unwrap();
    assert_eq!(
        record[..13],
        [
            23, 3, 3, 0, 25, 0x90, 0xbb, 0x91, 0x04, 0x8f, 0x24, 0xaf, 0x31
        ]
    );
    assert_eq!(&record[13..], &short[8..]);
    peer.write_all(&[wire(), record.clone(), record].concat())
        .await
        .unwrap();
    let mut buf = [0; 64];
    for _ in 0..2 {
        let n = tcp.recv(&mut buf).await.unwrap();
        assert_eq!(&buf[..n], short);
    }
}
