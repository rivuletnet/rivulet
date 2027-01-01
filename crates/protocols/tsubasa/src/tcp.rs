//! Section 9, TLS look over a direct system TCP connection. Only this look
//! guarantees record lengths in both directions. The prefix in §7 can be
//! random, and a byte stream does not preserve TCP segment boundaries.
use crate::{
    crypto::{Psk, Session},
    look,
};
use rivulet_core::{
    addr::Target,
    buf::{Buf, BufPool},
    component::Dialer,
    flow::{FlowContext, Network, ResolvePurpose},
    stream::Duplex,
    tag::Tag,
};
use rivulet_tls::crypto::{AesBlock, hmac_sha256, random};
use rivulet_transport::{
    exchange::Exchange,
    framer::{Framer, Measure},
};
use std::{future::poll_fn, io, net::SocketAddr, ops::Range};
use tokio::{sync::mpsc, task::JoinHandle};
use zeroize::Zeroizing;

const TLS_HEADER: usize = 5;
const DATA: u8 = 23;
const CCS: &[u8] = &[20, 3, 3, 0, 1, 1];
const MAX_RECORD: usize = (1 << 14) + 256;
const REPLY_WINDOW: usize = 1400;
const MIN_REPLY: usize = 56;

const PHASE_AND_PATH: u8 = 0x80; // Hybrid keys from the first packet, path zero.

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn record_len(bytes: &[u8], kind: u8) -> io::Result<usize> {
    let Some(&[ty, 3, 3, hi, lo]) = bytes.first_chunk() else {
        return Err(invalid("invalid Tsubasa TLS record header"));
    };
    let len = usize::from(u16::from_be_bytes([hi, lo]));
    if ty != kind || !(1..=MAX_RECORD).contains(&len) {
        return Err(invalid("invalid Tsubasa TLS record"));
    }
    Ok(len)
}

// Find the two authenticated inputs without waiting for the random tail
// of the answer. The 1400 bytes count from the very first record header.
async fn answer(stream: &mut Exchange) -> io::Result<(Range<usize>, Range<usize>)> {
    let hello_end = TLS_HEADER + record_len(stream.need(TLS_HEADER).await?, 22)?;
    let mut at = hello_end + CCS.len();
    if at + TLS_HEADER + MIN_REPLY > REPLY_WINDOW {
        return Err(invalid("oversized Tsubasa ServerHello"));
    }
    if &stream.need(at).await?[hello_end..at] != CCS {
        return Err(invalid("missing Tsubasa ChangeCipherSpec"));
    }
    while at + TLS_HEADER + MIN_REPLY <= REPLY_WINDOW {
        let body = at + TLS_HEADER;
        let len = record_len(&stream.need(body).await?[at..], DATA)?;
        at = (body + len).min(REPLY_WINDOW);
        if at - body >= MIN_REPLY {
            stream.need(at).await?;
            return Ok((TLS_HEADER..hello_end, body..at));
        }
    }
    Err(invalid("no room for Tsubasa handshake reply"))
}

pub(crate) async fn handshake(
    dialer: &dyn Dialer,
    addr: SocketAddr,
    psk: &Psk,
    name: &str,
    capabilities: u64,
) -> io::Result<(Session, Tcp)> {
    let hybrid = psk.hybrid(capabilities | (1 << 20))?;
    let mut sid = [0; 32];
    random(&mut sid);
    let hello = look::client_hello(&hybrid, name, &sid, false)?;
    if hello.len() + TLS_HEADER > 2800 {
        return Err(invalid("oversized Tsubasa ClientHello"));
    }
    let target = Target::Socket(addr);
    let mut flow = FlowContext::new(
        Network::Tcp,
        Tag::new("tsubasa").unwrap(),
        "0.0.0.0:0".parse().unwrap(),
        target.clone(),
        Default::default(),
    );
    flow.resolve_purpose = ResolvePurpose::NodeServer;
    let stream = dialer
        .connect(&flow, &target)
        .await
        .map_err(io::Error::other)?;
    let pool = BufPool::new(128 << 10);
    let mut stream = Exchange::new(stream, pool.clone());
    let mut request = vec![22, 3, 1];
    request.extend((hello.len() as u16).to_be_bytes());
    request.extend(hello);
    stream.send(&request).await?;

    let (hello, reply) = answer(&mut stream).await?;
    let server = &stream.buffered()[hello];
    let (peer, ct) = look::server_hello(server, &sid)?;
    let session = hybrid.finish(peer, ct, &stream.buffered()[reply.clone()])?;
    // After the handshake header, legacy version, random and echoed ID,
    // TLS_AES_256_GCM_SHA384 has a 48-byte Finished instead of 32.
    let cipher = 4 + 2 + 32 + 1 + sid.len();
    let hash = if server.get(cipher..cipher + 2) == Some(&[0x13, 2]) {
        48
    } else {
        32
    };
    let mut finished = vec![0; CCS.len() + TLS_HEADER + 4 + hash + 1 + 16];
    finished[..CCS.len()].copy_from_slice(CCS);
    let record = &mut finished[CCS.len()..];
    let size = (record.len() - TLS_HEADER) as u8;
    record[..TLS_HEADER].copy_from_slice(&[DATA, 3, 3, 0, size]);
    random(&mut record[TLS_HEADER..]);
    stream.send(&finished).await?;

    // Leave the entire reply record for the framer, including any part
    // that has yet to arrive. Its contents are never session packets.
    stream.consume(reply.start - TLS_HEADER);
    let tcp = Tcp::new(
        stream.into_duplex(),
        pool,
        psk,
        session.id(),
        session.header_len(),
    )?;
    Ok((session, tcp))
}

pub(crate) struct Tcp {
    recv: Framer,
    skip_reply: bool,
    send: mpsc::Sender<Buf>,
    writer: JoinHandle<io::Result<()>>,
    pool: BufPool,
    mask: AesBlock,
    width: usize,
    id: [u8; 4],
}

impl Drop for Tcp {
    fn drop(&mut self) {
        self.writer.abort();
    }
}

impl Tcp {
    fn new(
        stream: Duplex,
        pool: BufPool,
        psk: &Psk,
        id: [u8; 4],
        width: usize,
    ) -> io::Result<Self> {
        // HKDF-Expand, first block (§2).
        let key = Zeroizing::new(hmac_sha256(&psk.0[..], b"tsubasa tls record hp v1\x01"));
        let mask = AesBlock::new(&key[..16]).map_err(io::Error::other)?;
        let (send, mut queue) = mpsc::channel::<Buf>(32);
        let mut output = stream.send;
        let writer = tokio::spawn(async move {
            while let Some(record) = queue.recv().await {
                poll_fn(|cx| output.as_mut().poll_ready(cx)).await?;
                output.as_mut().start_send(record)?;
                poll_fn(|cx| output.as_mut().poll_flush(cx)).await?;
                // A system TCP socket need not preserve record boundaries. The
                // long-header peer expects individual pushed segments (§9).
                // Space stream bursts without busy-waiting on a worker.
                if width == 12 {
                    tokio::time::sleep(std::time::Duration::from_micros(250)).await;
                }
            }
            Ok(())
        });
        Ok(Self {
            recv: Framer::new(stream.recv, pool.clone()),
            skip_reply: true,
            send,
            writer,
            pool,
            mask,
            width,
            id,
        })
    }

    // Masking is its own inverse. Both directions sample only the sealed
    // bytes, leaving them unchanged for Session::open.
    fn header(&self, packet: &[u8]) -> [u8; 12] {
        let mut sample = *packet[self.width..].first_chunk::<16>().unwrap();
        self.mask.encrypt_block(&mut sample);
        std::array::from_fn(|i| packet[i] ^ sample[i])
    }

    pub(crate) async fn send(&mut self, data: &[u8]) -> io::Result<()> {
        if !(self.width + 17..=MAX_RECORD).contains(&data.len())
            || data[..4] != self.id
            || data[4] != PHASE_AND_PATH
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        // A cancelled reservation has sent nothing. Once accepted, the
        // writer owns the complete record even across a partial TCP write.
        let slot = self
            .send
            .reserve()
            .await
            .map_err(|_| io::ErrorKind::BrokenPipe)?;
        let mut record = self.pool.allocate(0, TLS_HEADER + data.len(), 0);
        record.append(&[DATA, 3, 3]);
        record.append(&(data.len() as u16).to_be_bytes());
        record.append(&self.header(data)[..self.width]);
        record.append(&data[self.width..]);
        slot.send(record);
        Ok(())
    }

    pub(crate) async fn recv(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            // A read can contain many records of padding.
            tokio::task::consume_budget().await;
            // Framer owns both the partial record and any read-ahead when
            // the caller drops this future to service another direction.
            let frame = tokio::select! {
                () = self.send.closed() => return Err(io::ErrorKind::BrokenPipe.into()),
                next = poll_fn(|cx| self.recv.poll_frame(cx, measure)) => next?,
            };
            let (_, record) = frame.ok_or(io::ErrorKind::UnexpectedEof)?;
            let data = record.as_slice();
            if std::mem::take(&mut self.skip_reply) || data.len() < self.width + 17 {
                continue;
            }
            let header = self.header(data);
            // The answer may have further records of random contents.
            // Session::open still authenticates every candidate.
            if header[..4] != self.id || header[4] != PHASE_AND_PATH {
                continue;
            }
            let packet = buf
                .get_mut(..data.len())
                .ok_or(io::ErrorKind::InvalidInput)?;
            packet[..self.width].copy_from_slice(&header[..self.width]);
            packet[self.width..].copy_from_slice(&data[self.width..]);
            return Ok(packet.len());
        }
    }
}

fn measure(bytes: &[u8]) -> io::Result<Measure<()>> {
    if bytes.len() < TLS_HEADER {
        return Ok(Measure::Need(TLS_HEADER));
    }
    Ok(Measure::Frame {
        header: (),
        header_len: TLS_HEADER,
        total: TLS_HEADER + record_len(bytes, DATA)?,
    })
}

#[cfg(test)]
mod tests;
