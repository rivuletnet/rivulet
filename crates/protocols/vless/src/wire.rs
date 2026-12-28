use rivulet_core::{
    addr::{Target, wire},
    buf::{Buf, BufPool},
    stream::Duplex,
};
use rivulet_transport::lazy::{self, Handshake, Response};
use std::io;

const VERSION: u8 = 0;
pub(crate) const MAX_REQUEST: usize = 19 + wire::MAX_LEN;
const VISION_ADDONS: &[u8] = b"\x0a\x10xtls-rprx-vision";

pub(crate) enum Command<'a> {
    Tcp(&'a Target),
    Udp(&'a Target),
    Mux,
}

pub(crate) fn request(uuid: &[u8; 16], command: Command<'_>, out: &mut [u8]) -> usize {
    request_with_addons(uuid, command, &[], out)
}

pub(crate) fn vision_request(uuid: &[u8; 16], command: Command<'_>) -> Vec<u8> {
    let mut bytes = [0; MAX_REQUEST + VISION_ADDONS.len()];
    let n = request_with_addons(uuid, command, VISION_ADDONS, &mut bytes);
    bytes[..n].to_vec()
}

fn request_with_addons(
    uuid: &[u8; 16],
    command: Command<'_>,
    addons: &[u8],
    out: &mut [u8],
) -> usize {
    out[0] = VERSION;
    out[1..17].copy_from_slice(uuid);
    out[17] = addons.len() as u8;
    let command_offset = 18 + addons.len();
    out[18..command_offset].copy_from_slice(addons);
    let target = match command {
        Command::Tcp(target) => {
            out[command_offset] = 1;
            target
        }
        Command::Udp(target) => {
            out[command_offset] = 2;
            target
        }
        Command::Mux => {
            out[command_offset] = 3;
            return command_offset + 1;
        }
    };
    let target_offset = command_offset + 1;
    target_offset + wire::encode(wire::MUX_COOL, target, &mut out[target_offset..])
}

pub(crate) fn response_len(input: &[u8]) -> io::Result<Option<usize>> {
    if input.first().is_some_and(|&version| version != VERSION) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid VLESS response version",
        ));
    }
    let Some(&addons_len) = input.get(1) else {
        return Ok(None);
    };
    let len = 2 + usize::from(addons_len);
    Ok((input.len() >= len).then_some(len))
}

/// Prepends bytes while preserving the space reserved by the lower layers.
pub(crate) fn prepend(
    pool: &BufPool,
    header: &[u8],
    data: Option<Buf>,
    headroom: usize,
    tailroom: usize,
) -> Buf {
    if let Some(mut data) = data {
        if data.headroom() >= header.len() + headroom && data.prepend(header) {
            return data;
        }
        let mut buf = pool.allocate(headroom, header.len() + data.as_slice().len(), tailroom);
        buf.append(header);
        buf.append(data.as_slice());
        buf
    } else {
        let mut buf = pool.allocate(headroom, header.len(), tailroom);
        buf.append(header);
        buf
    }
}

struct Request {
    header: Vec<u8>,
    pool: BufPool,
    headroom: usize,
    tailroom: usize,
}

impl Handshake for Request {
    fn request(&mut self, early: Option<Buf>) -> io::Result<Vec<Buf>> {
        let header = std::mem::take(&mut self.header);
        Ok(vec![prepend(
            &self.pool,
            &header,
            early,
            self.headroom,
            self.tailroom,
        )])
    }

    fn headroom(&self) -> usize {
        self.header.len()
    }
}

struct Reply;

impl Response for Reply {
    fn parse(&mut self, input: &[u8]) -> io::Result<Option<usize>> {
        response_len(input)
    }
}

pub(crate) fn connect(
    stream: Duplex,
    uuid: &[u8; 16],
    command: Command<'_>,
    pool: BufPool,
) -> Duplex {
    let mut header = [0; MAX_REQUEST];
    let n = request(uuid, command, &mut header);
    let request = Request {
        header: header[..n].to_vec(),
        pool: pool.clone(),
        headroom: stream.send.headroom(),
        tailroom: stream.send.tailroom(),
    };
    lazy::connect(stream, request, Reply, pool)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rivulet_core::{addr::DomainName, compat};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[test]
    fn requests_match_the_public_wire_format() {
        let uuid = [0xa5; 16];
        let mut bytes = [0; MAX_REQUEST];
        for (target, address) in [
            (
                Target::Socket("192.0.2.1:443".parse().unwrap()),
                vec![1, 192, 0, 2, 1],
            ),
            (
                Target::Domain(DomainName::new("dns.test").unwrap(), 443),
                [vec![2, 8], b"dns.test".to_vec()].concat(),
            ),
            (
                Target::Socket("[::1]:443".parse().unwrap()),
                [vec![3], std::net::Ipv6Addr::LOCALHOST.octets().to_vec()].concat(),
            ),
        ] {
            for (command, code) in [(Command::Tcp(&target), 1), (Command::Udp(&target), 2)] {
                let n = request(&uuid, command, &mut bytes);
                assert_eq!(&bytes[..19], &[&[0], uuid.as_slice(), &[0, code]].concat());
                assert_eq!(&bytes[19..n], &[&[1, 187], address.as_slice()].concat());
                assert_eq!(
                    wire::decode(wire::MUX_COOL, &bytes[19..n]),
                    Ok((target.clone(), n - 19))
                );
            }
        }
        let n = request(&uuid, Command::Mux, &mut bytes);
        assert_eq!(&bytes[..n], &[&[0], uuid.as_slice(), &[0, 3]].concat());
        let vision = vision_request(&uuid, Command::Mux);
        assert_eq!(&vision[..17], &[&[0], uuid.as_slice()].concat());
        assert_eq!(&vision[17..], b"\x12\x0a\x10xtls-rprx-vision\x03");
    }

    #[tokio::test]
    async fn response_can_arrive_in_separate_reads() {
        let pool = BufPool::new(1 << 16);
        let (client, mut server) = tokio::io::duplex(1);
        let client = connect(
            compat::from_tokio(client, pool.clone()),
            &[1; 16],
            Command::Mux,
            pool.clone(),
        );
        let mut client = compat::into_tokio(client, pool);
        let ((), ()) = tokio::join!(
            async {
                let mut header = [0; 19];
                server.read_exact(&mut header).await.unwrap();
                assert_eq!(header[18], 3);
                server.write_all(b"\x00\x02abhello").await.unwrap();
            },
            async {
                let mut payload = [0; 5];
                client.read_exact(&mut payload).await.unwrap();
                assert_eq!(&payload, b"hello");
            }
        );
        assert!(response_len(&[1]).is_err());
    }
}
