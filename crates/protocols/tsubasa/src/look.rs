//! Tsubasa v2 QUIC carrier (§8), authenticated flows of one session.
use crate::crypto::{Hybrid, Psk, Session};
use rivulet_tls::{
    crypto::{AesBlock, hmac_sha256, random, random_u64},
    quic::initial_secrets,
};
use std::{io, time::Duration};
use tokio::{
    net::UdpSocket,
    time::{Instant, timeout_at},
};
use zeroize::Zeroizing;

mod hello;
mod initial;
mod response;
#[cfg(test)]
mod tests;

pub(crate) use hello::{client_hello, server_hello};
use initial::Keys;
use response::Responses;

pub(super) const SIZE: usize = 1250;

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid Tsubasa QUIC packet")
}

// HKDF-Expand with SHA-256, first block. Only the hello tail needs a second.
fn expand(psk: &Psk, info: &[&[u8]]) -> Zeroizing<[u8; 32]> {
    let mut bytes = info.concat();
    bytes.push(1);
    Zeroizing::new(hmac_sha256(&psk.0[..], &bytes))
}

fn aes(psk: &Psk, info: &[&[u8]]) -> io::Result<AesBlock> {
    AesBlock::new(&expand(psk, info)[..16]).map_err(io::Error::other)
}

pub(crate) struct Look {
    header: usize,
    cid: [u8; 8],
    hp: Box<AesBlock>,
}

impl Look {
    fn new(psk: &Psk, id: [u8; 4], header: usize) -> io::Result<Self> {
        Self::for_path(psk, id, 0, header)
    }

    fn for_path(psk: &Psk, id: [u8; 4], path: u8, header: usize) -> io::Result<Self> {
        let mut block = [0; 16];
        block[..4].copy_from_slice(&id);
        block[4] = path;
        aes(psk, &[b"tsubasa quic data cid v1"])?.encrypt_block(&mut block);
        Ok(Self {
            header,
            cid: *block.first_chunk().unwrap(),
            hp: Box::new(aes(psk, &[b"tsubasa quic data hp v1"])?),
        })
    }

    fn mask(&self, packet: &mut [u8]) -> io::Result<()> {
        let (header, sealed) = packet
            .split_at_mut_checked(self.header)
            .ok_or_else(invalid)?;
        let mut sample = *sealed.first_chunk().ok_or_else(invalid)?;
        self.hp.encrypt_block(&mut sample);
        for (byte, mask) in header.iter_mut().zip(sample) {
            *byte ^= mask;
        }
        Ok(())
    }

    pub(crate) fn wrap(&self, data: &[u8]) -> io::Result<Vec<u8>> {
        if data.len() > SIZE - 9 {
            return Err(invalid());
        }
        let mut wire = Vec::with_capacity(9 + data.len());
        wire.push(0x40 | (random_u64() as u8 & 31));
        wire.extend(self.cid);
        wire.extend_from_slice(data);
        self.mask(&mut wire[9..])?;
        Ok(wire)
    }

    pub(crate) fn unwrap(&self, data: &[u8]) -> io::Result<Vec<u8>> {
        let Some((&first, body)) = data.split_first() else {
            return Err(invalid());
        };
        if first & 0xc0 != 0x40 {
            return Err(invalid());
        }
        // Server packets omit the CID. Authentication and replay checks
        // still belong to Session::open after removing this outer header.
        let mut packet = body.to_vec();
        self.mask(&mut packet)?;
        Ok(packet)
    }
}

pub(crate) async fn handshake(
    socket: &UdpSocket,
    psk: &Psk,
    name: &str,
    capabilities: u64,
) -> io::Result<(Session, Look)> {
    exchange(socket, psk, name, psk.hybrid(capabilities)?).await
}

/// §8.6: authenticate the extra flow, but keep the original traffic keys,
/// counter spaces, negotiated header width and replay windows.
pub(crate) async fn further(
    socket: &UdpSocket,
    psk: &Psk,
    name: &str,
    capabilities: u64,
    id: [u8; 4],
    header: usize,
) -> io::Result<Look> {
    let mut hybrid = psk.hybrid(capabilities)?;
    hybrid.path = Some((id, 1));
    let _ = exchange(socket, psk, name, hybrid).await?;
    Look::for_path(psk, id, 1, header)
}

async fn exchange(
    socket: &UdpSocket,
    psk: &Psk,
    name: &str,
    hybrid: Hybrid,
) -> io::Result<(Session, Look)> {
    let hello = client_hello(&hybrid, name, &[], true)?;
    let prefix = 55 + random_u64() as usize % 32;
    let mut dcid = [0; 8];
    random(&mut dcid);
    let (client, server) = initial_secrets(&dcid);
    let client = Keys::from(client);
    let mut responses = Responses::new(server.into(), psk, hybrid.public().0);
    let mut buf = vec![0; 16384];
    let mut pn = 0;
    let until = Instant::now() + Duration::from_secs(5);
    for wait in [300, 600, 1200, 2400, 4800] {
        for frames in initial::flight(&hello, prefix)? {
            socket.send(&client.seal(&dcid, pn, &frames)?).await?;
            pn += 1;
        }
        let deadline = until.min(Instant::now() + Duration::from_millis(wait));
        while Instant::now() < deadline {
            let Ok(received) = timeout_at(deadline, socket.recv(&mut buf)).await else {
                break;
            };
            let Some((session, ack, aes256)) = responses.receive(&buf[..received?], psk, &hybrid)
            else {
                continue;
            };
            // The Initial's source CID is public. Derive the same CID from
            // the authenticated session ID instead of trusting the wire.
            let look = Look::new(psk, session.id(), session.header_len())?;
            socket
                .send(&client.seal(&look.cid, pn, &initial::ack(ack))?)
                .await?;
            for size in [39, if aes256 { 89 } else { 73 }] {
                socket.send(&initial::finished(&look.cid, size)).await?;
            }
            return Ok((session, look));
        }
        if Instant::now() >= until {
            break;
        }
    }
    Err(io::Error::new(
        io::ErrorKind::TimedOut,
        "Tsubasa QUIC handshake timed out",
    ))
}
