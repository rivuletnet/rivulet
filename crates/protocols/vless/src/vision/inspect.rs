use super::frame::Command;

// A bounded prefix on the two halves, independent of TCP read boundaries.
const WINDOW: usize = 256 * 1024;
const MAX_HELLO: usize = 64 * 1024;
const MAX_RECORD: usize = (16 + 2) * 1024;
const HELLO_RETRY_RANDOM: [u8; 32] = [
    0xcf, 0x21, 0xad, 0x74, 0xe5, 0x9a, 0x61, 0x11, 0xbe, 0x1d, 0x8c, 0x02, 0x1e, 0x65, 0xb8, 0x91,
    0xc2, 0xa2, 0x11, 0x16, 0x7a, 0xbb, 0x8c, 0x5e, 0x07, 0x9e, 0x09, 0xe2, 0xc8, 0xa8, 0x33, 0x9c,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Verdict {
    Observe,
    Direct,
    OuterTls,
}

pub(super) struct Probe {
    upload: Lane,
    download: Lane,
    hello: Vec<u8>,
    left: usize,
    verdict: Verdict,
    tls_hint: bool,
}

impl Default for Probe {
    fn default() -> Self {
        Self {
            upload: Lane::default(),
            download: Lane::default(),
            hello: Vec::new(),
            left: WINDOW,
            verdict: Verdict::Observe,
            tls_hint: false,
        }
    }
}

impl Probe {
    /// Returns the command and the prefix that still needs Vision framing.
    pub(super) fn upload(&mut self, bytes: &[u8]) -> (Command, usize) {
        if let Some(end) = self.consume(bytes, true) {
            return (Command::Direct, end);
        }
        let command = match self.verdict {
            Verdict::OuterTls => Command::End,
            _ if self.left == 0 => Command::End,
            _ => Command::Continue,
        };
        (command, bytes.len())
    }

    pub(super) fn download(&mut self, bytes: &[u8]) {
        if self.verdict == Verdict::Observe {
            self.consume(bytes, false);
        }
    }

    pub(super) fn tls_hint(&self) -> bool {
        self.tls_hint
    }

    fn consume(&mut self, bytes: &[u8], upload: bool) -> Option<usize> {
        if self.verdict == Verdict::OuterTls {
            return None;
        }
        let len = bytes.len().min(self.left);
        let mut bytes = &bytes[..len];
        self.left -= len;
        let lane = if upload {
            &mut self.upload
        } else {
            &mut self.download
        };
        while !bytes.is_empty() {
            if lane.remaining == 0 {
                if lane.used == 0 {
                    // Early data that started before the ServerHello cannot
                    // trigger the handoff, even if it completes afterwards.
                    lane.can_switch = upload && self.verdict == Verdict::Direct;
                }
                let n = bytes.len().min(5 - lane.used);
                lane.header[lane.used..lane.used + n].copy_from_slice(&bytes[..n]);
                lane.used += n;
                bytes = &bytes[n..];
                if lane.used != 5 {
                    break;
                }
                let Some(size) = record_size(&lane.header) else {
                    self.verdict = Verdict::OuterTls;
                    self.hello.clear();
                    return None;
                };
                lane.used = 0;
                lane.remaining = size;
                lane.fresh = true;
            }
            let n = bytes.len().min(lane.remaining);
            if n == 0 {
                break;
            }
            let data = &bytes[..n];
            if self.verdict == Verdict::Observe && lane.header[0] == 22 {
                if upload {
                    self.tls_hint |= lane.fresh && data[0] == 1;
                } else if lane.verdict.is_none() {
                    self.tls_hint |= !self.hello.is_empty() || (lane.fresh && data[0] == 2);
                    let verdict = observe_server_hello(&mut self.hello, data);
                    if verdict != Verdict::Observe {
                        lane.verdict = Some(verdict);
                    }
                }
            }
            bytes = &bytes[n..];
            lane.remaining -= n;
            lane.fresh = false;
            if lane.remaining == 0 {
                if lane.can_switch && lane.header[..3] == [23, 3, 3] {
                    self.left += bytes.len();
                    return Some(len - bytes.len());
                }
                if let Some(verdict) = lane.verdict.take() {
                    self.verdict = verdict;
                    self.hello = Vec::new();
                }
            }
        }
        if self.left == 0 {
            self.hello = Vec::new();
        }
        None
    }
}

#[derive(Default)]
struct Lane {
    header: [u8; 5],
    used: usize,
    remaining: usize,
    fresh: bool,
    can_switch: bool,
    verdict: Option<Verdict>,
}

fn record_size(header: &[u8; 5]) -> Option<usize> {
    let size = usize::from(u16::from_be_bytes([header[3], header[4]]));
    (matches!(header[0], 20..=23)
        && header[1] == 3
        && header[2] <= 3
        && (1..=MAX_RECORD).contains(&size))
    .then_some(size)
}

fn observe_server_hello(pending: &mut Vec<u8>, chunk: &[u8]) -> Verdict {
    if pending.len() + chunk.len() > MAX_HELLO + 4 {
        return Verdict::OuterTls;
    }
    pending.extend_from_slice(chunk);
    while let Some(&[kind, a, b, c]) = pending.first_chunk::<4>() {
        let len = u32::from_be_bytes([0, a, b, c]) as usize;
        if kind != 2 || !(38..=MAX_HELLO).contains(&len) {
            return Verdict::OuterTls;
        }
        let Some(body) = pending.get(4..4 + len) else {
            break;
        };
        match server_hello(body) {
            Some(Hello::Retry) => {
                pending.drain(..4 + len);
            }
            Some(Hello::Direct) => return Verdict::Direct,
            None => return Verdict::OuterTls,
        }
    }
    Verdict::Observe
}

enum Hello {
    Retry,
    Direct,
}

fn server_hello(body: &[u8]) -> Option<Hello> {
    let legacy_version = body.get(..2)?;
    let random = body.get(2..34)?;
    let id_len = usize::from(*body.get(34)?);
    if legacy_version != [3, 3] || id_len > 32 {
        return None;
    }
    let [
        cipher_hi,
        cipher_lo,
        compression,
        len_hi,
        len_lo,
        extensions @ ..,
    ] = body.get(35 + id_len..)?
    else {
        return None;
    };
    if *compression != 0 || extensions.len() != usize::from(u16::from_be_bytes([*len_hi, *len_lo]))
    {
        return None;
    }
    let mut rest = extensions;
    let mut tls13 = false;
    while !rest.is_empty() {
        let &[kind_hi, kind_lo, len_hi, len_lo] = rest.first_chunk::<4>()?;
        let size = usize::from(u16::from_be_bytes([len_hi, len_lo]));
        let (data, next) = rest[4..].split_at_checked(size)?;
        if [kind_hi, kind_lo] == [0, 43] {
            if tls13 || data != [3, 4] {
                return None;
            }
            tls13 = true;
        }
        rest = next;
    }
    if !tls13 {
        return None;
    }
    if random == HELLO_RETRY_RANDOM {
        return Some(Hello::Retry);
    }
    matches!([*cipher_hi, *cipher_lo], [0x13, 1..=4]).then_some(Hello::Direct)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(kind: u8, bytes: &[u8]) -> Vec<u8> {
        let mut out = vec![kind, 3, 3];
        out.extend_from_slice(&(bytes.len() as u16).to_be_bytes());
        out.extend_from_slice(bytes);
        out
    }

    fn hello(cipher: u16, retry: bool, extensions: &[u8]) -> Vec<u8> {
        let mut body = vec![3, 3];
        body.extend_from_slice(if retry { &HELLO_RETRY_RANDOM } else { &[0; 32] });
        body.push(32);
        body.extend_from_slice(&[0x53; 32]);
        body.extend_from_slice(&cipher.to_be_bytes());
        body.push(0);
        body.extend_from_slice(&(extensions.len() as u16).to_be_bytes());
        body.extend_from_slice(extensions);
        let mut message = vec![2, 0, 0, body.len() as u8];
        message.extend(body);
        message
    }

    const TLS13: &[u8] = &[0, 43, 0, 2, 3, 4];

    #[test]
    fn detects_supported_suites_in_hellos_split_across_chunks_and_records() {
        for cipher in [0x1301, 0x1302, 0x1303, 0x1304, 0x1305, 0x1306] {
            let mut probe = Probe::default();
            for byte in record(22, &[1, 0, 0, 1, 0]) {
                assert_eq!(probe.upload(&[byte]), (Command::Continue, 1));
            }
            assert!(probe.tls_hint());
            // First record stops inside the cipher suite. The selected
            // version and second record header are then fed byte by byte.
            let hello = hello(cipher, false, TLS13);
            let mut transcript = record(22, &hello[..72]);
            transcript.extend(record(22, &hello[72..]));
            for byte in transcript {
                probe.download(&[byte]);
            }
            let expected = if cipher <= 0x1304 {
                Command::Direct
            } else {
                Command::End
            };
            let app = record(23, b"application");
            assert_eq!(probe.upload(&app), (expected, app.len()));
        }
    }

    #[test]
    fn waits_for_real_server_hello_after_retry_and_ignores_early_data() {
        let mut probe = Probe::default();
        let early_data = record(23, b"early data");
        assert_eq!(probe.upload(&record(22, &[1])), (Command::Continue, 6));
        assert_eq!(
            probe.upload(&early_data),
            (Command::Continue, early_data.len())
        );
        probe.download(&record(22, &hello(0x1301, true, TLS13)));
        assert_eq!(probe.upload(&early_data[..3]), (Command::Continue, 3));
        probe.download(&record(20, &[1]));
        // A selected PSK extension on a resumed handshake still requires
        // the independently parsed selected-version extension.
        let mut extensions = TLS13.to_vec();
        extensions.extend_from_slice(&[0, 41, 0, 2, 0, 0]);
        probe.download(&record(22, &hello(0x1301, false, &extensions)));
        let tail = &early_data[3..];
        assert_eq!(probe.upload(tail), (Command::Continue, tail.len()));
        let ccs = record(20, &[1]);
        let first = record(23, b"first");
        let app_batch = [ccs.as_slice(), &first, &record(23, b"b")[..3]].concat();
        assert_eq!(
            probe.upload(&app_batch),
            (Command::Direct, ccs.len() + first.len())
        );
    }

    #[test]
    fn tls12_plaintext_and_misplaced_version_fall_back_to_outer_tls() {
        for downlink in [
            b"hello, this is a plain response".to_vec(),
            record(22, &hello(0xc030, false, &[])),
            record(22, &hello(0x1301, false, &[0, 9, 0, 6, 0, 43, 0, 2, 3, 4])),
        ] {
            let mut probe = Probe::default();
            probe.download(&downlink);
            let app = record(23, b"application");
            assert_eq!(probe.upload(&app), (Command::End, app.len()));
        }
    }

    #[test]
    fn stops_observing_at_a_finite_stream_prefix() {
        let mut probe = Probe::default();
        let early = record(23, &[0; 16 * 1024]);
        let mut command = Command::Continue;
        for _ in 0..32 {
            command = probe.upload(&early).0;
        }
        assert_eq!(command, Command::End);
    }
}
