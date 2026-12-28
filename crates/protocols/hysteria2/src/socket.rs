use quinn::{
    AsyncUdpSocket, UdpPoller,
    udp::{RecvMeta, Transmit},
};
use rivulet_tls::crypto;
use rivulet_transport::quic::SocketLayer;
use std::{
    fmt,
    io::{self, IoSliceMut},
    net::SocketAddr,
    pin::Pin,
    sync::{Arc, Mutex},
    task::{Context, Poll, ready},
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

const SALT_LEN: usize = 8;

pub(crate) struct Layer {
    pub(crate) peer: SocketAddr,
    pub(crate) ports: Arc<[u16]>,
    pub(crate) interval: Duration,
    pub(crate) key: Option<Arc<Zeroizing<String>>>,
}

struct Hop {
    index: usize,
    since: Instant,
}

struct Socket {
    inner: Arc<dyn AsyncUdpSocket>,
    peer: SocketAddr,
    ports: Arc<[u16]>,
    interval: Duration,
    hop: Mutex<Hop>,
    key: Option<Arc<Zeroizing<String>>>,
    encoder: Mutex<Encoder>,
}

impl SocketLayer for Layer {
    fn changes_peer(&self) -> bool {
        self.ports.len() > 1
    }

    fn wrap(&self, socket: Arc<dyn AsyncUdpSocket>) -> io::Result<Arc<dyn AsyncUdpSocket>> {
        Ok(Arc::new(Socket {
            inner: socket,
            peer: self.peer,
            ports: self.ports.clone(),
            interval: self.interval,
            hop: Mutex::new(Hop {
                index: self
                    .ports
                    .binary_search(&self.peer.port())
                    .expect("initial port from configured list"),
                since: Instant::now(),
            }),
            key: self.key.clone(),
            encoder: Mutex::default(),
        }))
    }
}

impl fmt::Debug for Socket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Hysteria2Socket")
            .field("peer", &self.peer)
            .finish_non_exhaustive()
    }
}

impl Socket {
    fn destination(&self, destination: SocketAddr) -> SocketAddr {
        if destination != self.peer || self.ports.len() < 2 {
            return destination;
        }
        let mut hop = self.hop.lock().unwrap();
        let now = Instant::now();
        if now.duration_since(hop.since) >= self.interval {
            // Pick any configured port other than the current one.
            let offset = 1 + crypto::random_u64() as usize % (self.ports.len() - 1);
            hop.index = (hop.index + offset) % self.ports.len();
            hop.since = now;
        }
        let mut address = destination;
        address.set_port(self.ports[hop.index]);
        address
    }

    fn receive(&self, buf: &mut [u8], meta: &mut RecvMeta) -> bool {
        if meta.addr.ip() != self.peer.ip() || self.ports.binary_search(&meta.addr.port()).is_err()
        {
            return false;
        }
        meta.addr = self.peer;
        let Some(key) = &self.key else { return true };
        if meta.stride <= SALT_LEN || meta.len > buf.len() {
            return false;
        }
        let mut output = 0;
        for offset in (0..meta.len).step_by(meta.stride) {
            let end = (offset + meta.stride).min(meta.len);
            let packet = &mut buf[offset..end];
            let Some(len) = decode(key.as_bytes(), packet) else {
                break;
            };
            buf.copy_within(offset + SALT_LEN..end, output);
            output += len;
        }
        meta.len = output;
        meta.stride -= SALT_LEN;
        output != 0
    }
}

impl AsyncUdpSocket for Socket {
    fn create_io_poller(self: Arc<Self>) -> Pin<Box<dyn UdpPoller>> {
        self.inner.clone().create_io_poller()
    }

    fn try_send(&self, transmit: &Transmit<'_>) -> io::Result<()> {
        let destination = self.destination(transmit.destination);
        let Some(key) = &self.key else {
            return self.inner.try_send(&Transmit {
                destination,
                ..*transmit
            });
        };
        let mut encoder = self.encoder.lock().unwrap();
        let mut encoded = encoder.encode(key.as_bytes(), transmit);
        encoded.destination = destination;
        self.inner.try_send(&encoded)
    }

    fn poll_recv(
        &self,
        cx: &mut Context<'_>,
        buffers: &mut [IoSliceMut<'_>],
        metadata: &mut [RecvMeta],
    ) -> Poll<io::Result<usize>> {
        // Keep the driver's receive buffers sized for the underlying GRO.
        // Compact valid packets without changing their segment boundaries.
        for _ in 0..4 {
            let count = ready!(self.inner.poll_recv(cx, buffers, metadata))?;
            let mut accepted = 0;
            for index in 0..count {
                if self.receive(&mut buffers[index], &mut metadata[index]) {
                    if accepted != index {
                        let (before, after) = buffers.split_at_mut(index);
                        let len = metadata[index].len;
                        before[accepted][..len].copy_from_slice(&after[0][..len]);
                        metadata[accepted] = metadata[index];
                    }
                    accepted += 1;
                }
            }
            if accepted != 0 {
                return Poll::Ready(Ok(accepted));
            }
        }
        cx.waker().wake_by_ref();
        Poll::Pending
    }

    fn local_addr(&self) -> io::Result<SocketAddr> {
        self.inner.local_addr()
    }

    fn max_transmit_segments(&self) -> usize {
        self.inner.max_transmit_segments()
    }

    fn max_receive_segments(&self) -> usize {
        self.inner.max_receive_segments()
    }

    fn may_fragment(&self) -> bool {
        self.inner.may_fragment()
    }
}

/// Masks `payload` with the hash of `key` and `salt`, over and over.
fn xor(key: &[u8], salt: &[u8; SALT_LEN], payload: &mut [u8]) {
    let hash = crypto::salamander_hash(key, salt);
    // Whole blocks of a known length take vector instructions.
    let (blocks, rest) = payload.as_chunks_mut::<{ crypto::BLAKE2B256_LEN }>();
    for block in blocks {
        *block = std::array::from_fn(|i| block[i] ^ hash[i]);
    }
    for (byte, mask) in rest.iter_mut().zip(&hash) {
        *byte ^= mask;
    }
}

/// Random salts, drawn many at a time: each draw is a system call, which for
/// an acknowledgement of a few bytes would cost more than its encryption.
struct Salts {
    drawn: [[u8; SALT_LEN]; 64],
    left: usize,
}

impl Default for Salts {
    fn default() -> Self {
        Self {
            drawn: [[0; SALT_LEN]; 64],
            left: 0,
        }
    }
}

impl Salts {
    fn next(&mut self) -> [u8; SALT_LEN] {
        if self.left == 0 {
            crypto::random(self.drawn.as_flattened_mut());
            self.left = self.drawn.len();
        }
        self.left -= 1;
        self.drawn[self.left]
    }
}

#[derive(Default)]
struct Encoder {
    buffer: Vec<u8>,
    salts: Salts,
}

impl Encoder {
    fn encode(&mut self, key: &[u8], transmit: &Transmit<'_>) -> Transmit<'_> {
        let contents = transmit.contents;
        let stride = transmit.segment_size.unwrap_or(contents.len()).max(1);
        let segments = contents.len().div_ceil(stride).max(1);
        self.buffer.clear();
        for payload in contents.chunks(stride) {
            let salt = self.salts.next();
            self.buffer.extend_from_slice(&salt);
            let start = self.buffer.len();
            self.buffer.extend_from_slice(payload);
            xor(key, &salt, &mut self.buffer[start..]);
        }
        Transmit {
            destination: transmit.destination,
            ecn: transmit.ecn,
            contents: &self.buffer,
            segment_size: (segments > 1).then_some(stride + SALT_LEN),
            src_ip: transmit.src_ip,
        }
    }
}

fn decode(key: &[u8], packet: &mut [u8]) -> Option<usize> {
    let (salt, payload) = packet.split_first_chunk_mut::<SALT_LEN>()?;
    if payload.is_empty() {
        return None;
    }
    xor(key, salt, payload);
    Some(payload.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn salamander_known_packet() {
        let mut packet = *b"12345678\xb1\x3f\x92\xf5";
        assert_eq!(decode(b"password", &mut packet), Some(4));
        assert_eq!(&packet[8..], b"test");
        assert_eq!(decode(b"password", &mut packet[..8]), None);
    }

    #[test]
    fn salamander_repeats_the_hash_over_a_payload_of_any_length() {
        let salt = *b"12345678";
        let hash = crypto::salamander_hash(b"password", &salt);
        for len in [1, 31, 32, 33, 64, 1200, 1237] {
            let mut payload: Vec<_> = (0..len).map(|i| (i % 251) as u8).collect();
            let expected: Vec<_> = (0..len).map(|i| (i % 251) as u8 ^ hash[i % 32]).collect();
            xor(b"password", &salt, &mut payload);
            assert_eq!(payload, expected);
        }
    }

    #[test]
    fn salamander_uses_each_salt_once() {
        let mut salts = Salts::default();
        let drawn: std::collections::HashSet<_> = (0..1000).map(|_| salts.next()).collect();
        assert_eq!(drawn.len(), 1000);
    }

    #[test]
    fn salamander_encodes_each_segment_in_one_transmit() {
        let data: Vec<_> = (0..211).map(|i| (i % 251) as u8).collect();
        let destination = "127.0.0.1:443".parse().unwrap();
        let transmit = Transmit {
            destination,
            ecn: Some(quinn::udp::EcnCodepoint::Ect0),
            contents: &data,
            segment_size: Some(96),
            src_ip: Some(destination.ip()),
        };
        let mut encoder = Encoder::default();
        let encoded = encoder.encode(b"password", &transmit);
        assert_eq!(encoded.segment_size, Some(104));
        assert_eq!(encoded.contents.len(), data.len() + 3 * SALT_LEN);
        assert_eq!(encoded.destination, transmit.destination);
        assert_eq!(encoded.ecn, transmit.ecn);
        assert_eq!(encoded.src_ip, transmit.src_ip);
        for (packet, payload) in encoded.contents.chunks(104).zip(data.chunks(96)) {
            let mut packet = packet.to_vec();
            assert_eq!(decode(b"password", &mut packet), Some(payload.len()));
            assert_eq!(&packet[SALT_LEN..], payload);
        }

        let storage = encoder.buffer.as_ptr();
        let single = Transmit {
            segment_size: None,
            contents: &data[..19],
            ..transmit
        };
        let encoded = encoder.encode(b"password", &single);
        assert_eq!(encoded.segment_size, None);
        assert_eq!(encoded.contents.len(), 19 + SALT_LEN);
        assert_eq!(encoded.contents.as_ptr(), storage);
    }

    #[test]
    fn salamander_keeps_the_underlying_batch_limit() {
        #[derive(Debug)]
        struct BatchSocket;

        impl AsyncUdpSocket for BatchSocket {
            fn create_io_poller(self: Arc<Self>) -> Pin<Box<dyn UdpPoller>> {
                unreachable!()
            }

            fn try_send(&self, _: &Transmit<'_>) -> io::Result<()> {
                unreachable!()
            }

            fn poll_recv(
                &self,
                _: &mut Context<'_>,
                _: &mut [IoSliceMut<'_>],
                _: &mut [RecvMeta],
            ) -> Poll<io::Result<usize>> {
                unreachable!()
            }

            fn local_addr(&self) -> io::Result<SocketAddr> {
                unreachable!()
            }

            fn max_transmit_segments(&self) -> usize {
                8
            }
        }

        let layer = Layer {
            peer: "127.0.0.1:443".parse().unwrap(),
            ports: Arc::from([443]),
            interval: Duration::from_secs(30),
            key: Some(Arc::new(Zeroizing::new("password".into()))),
        };
        let socket = layer.wrap(Arc::new(BatchSocket)).unwrap();
        assert_eq!(socket.max_transmit_segments(), 8);
    }
}
