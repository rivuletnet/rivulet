//! §5.15. One outstanding flow on a direct QUIC session. Its socket is
//! connected to the configured peer before advertising our local port.
//! Only the authenticated control channel can authorize an early start.
use tokio::sync::oneshot;

pub(crate) const CAP: u64 = 1 << 31;

pub(crate) struct Request {
    port: u16,
    server: u16,
    nonce: u16,
    pub(crate) seen: bool,
    done: oneshot::Sender<bool>,
}

impl Request {
    pub(crate) fn new(port: u16, server: u16) -> (Box<Self>, oneshot::Receiver<bool>) {
        let (done, ready) = oneshot::channel();
        (
            Box::new(Self {
                port,
                server,
                nonce: rivulet_tls::crypto::random_u64() as u16,
                seen: false,
                done,
            }),
            ready,
        )
    }

    pub(crate) fn declare(&self, fields: &mut Vec<u8>) {
        if !self.seen && !self.done.is_closed() {
            fields.extend([0x1c, 8, 0, 1]);
            for value in [self.port, self.server, self.nonce] {
                fields.extend(value.to_be_bytes());
            }
        }
    }

    pub(crate) fn reply(&self, value: &[u8]) -> Option<bool> {
        let (_, entries) = value.split_first_chunk::<2>()?;
        let (items, tail) = entries.as_chunks::<6>();
        if !tail.is_empty() || !(1..=8).contains(&items.len()) {
            return None;
        }
        let mut answer = None;
        for &[a, b, c, d, e, f] in items {
            if u16::from_be_bytes([a, b]) == self.port && u16::from_be_bytes([e, f]) == self.nonce {
                let server = u16::from_be_bytes([c, d]);
                if answer.is_some() || (server != self.server && server != 0) {
                    return None;
                }
                answer = Some(server != 0);
            }
        }
        answer
    }

    pub(crate) fn finish(self, accepted: bool) {
        let _ = self.done.send(accepted);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::control::{Control, Packet, Stats};
    use tokio::time::Instant;

    fn request() -> (Request, oneshot::Receiver<bool>) {
        let (done, ready) = oneshot::channel();
        (
            Request {
                port: 0x1234,
                server: 0x9876,
                nonce: 0x2233,
                seen: false,
                done,
            },
            ready,
        )
    }

    #[test]
    fn reply_must_name_our_flow_and_cannot_redirect_it() {
        let (request, _rx) = request();
        let mut fields = Vec::new();
        request.declare(&mut fields);
        assert_eq!(fields, [0x1c, 8, 0, 1, 0x12, 0x34, 0x98, 0x76, 0x22, 0x33]);
        let reply = &fields[2..];
        assert_eq!(request.reply(reply), Some(true));
        for i in 0..reply.len() {
            assert_eq!(request.reply(&reply[..i]), None);
        }
        for i in 2..8 {
            let mut bad = reply.to_vec();
            bad[i] ^= 1;
            assert_eq!(request.reply(&bad), None);
        }
        let mut batch = vec![0, 7];
        for _ in 0..7 {
            batch.extend([0; 6]);
        }
        batch.extend(&reply[2..]);
        assert_eq!(request.reply(&batch), Some(true));
        batch.extend([0; 6]);
        assert_eq!(request.reply(&batch), None);
        assert_eq!(request.reply(&[reply, &reply[2..]].concat()), None);
    }

    #[test]
    fn seen_stops_retries_but_only_knocked_can_release_the_waiter() {
        for accepted in [true, false] {
            let (request, mut ready) = request();
            let now = Instant::now();
            let mut c = Control::new(
                crate::settings::Addresses::parse("10.9.0.2/24").unwrap(),
                false,
                CAP,
            );
            c.knock = Some(Box::new(request));
            let mut stats = Stats::new(now);
            let packet = || Packet {
                counter: 0,
                bytes: 80,
                now,
            };
            assert!(c.announce(now).windows(2).any(|w| w == [0x1c, 8]));
            c.accept(&mut [0x80, 2, 3, 0x1c, 0, 1, 0, 5], &mut stats, packet())
                .unwrap();
            assert!(!c.announce(now).windows(2).any(|w| w == [0x1c, 8]));
            let mut frame = vec![0x80, 0x1d, 8, 0, 3, 0x12, 0x34, 0x98, 0x76, 0x22, 0x33];
            if !accepted {
                frame[7..9].fill(0);
            }
            let mut truncated = [frame.as_slice(), &[2, 9, 0, 12]].concat();
            assert!(c.accept(&mut truncated, &mut stats, packet()).is_none());
            assert_eq!(ready.try_recv(), Err(oneshot::error::TryRecvError::Empty));
            frame.extend([0, 10]);
            let (_, ack) = c.accept(&mut frame, &mut stats, packet()).unwrap();
            assert!(ack.unwrap().windows(3).any(|w| w == [0x1d, 0, 3]));
            assert_eq!(ready.try_recv(), Ok(accepted));
            assert!(c.knock.is_none());
        }
    }
}
