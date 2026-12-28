//! Reading the destination's host name from the first bytes of a stream: the
//! server name of a TLS ClientHello or the `Host` header of an HTTP/1
//! request.
//!
//! QUIC is sniffed from the client's Initial packets ([`crate::quic`]).
use rivulet_config::rules::Protocol;
use rivulet_core::addr::DomainName;
use rivulet_dns::hickory_proto::{
    op::Message,
    serialize::binary::{BinDecodable, BinDecoder},
};

/// Most bytes read while sniffing; a ClientHello with a large post-quantum
/// key share still fits.
pub(crate) const MAX_SNIFF: usize = 16 * 1024;

/// What the bytes read so far say.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum Sniffed {
    /// A host name was found.
    Host(DomainName),
    /// The bytes may still turn into something recognisable.
    NeedMore,
    /// Not TLS or HTTP, or no usable name in it.
    Nothing,
}

/// Looks for a host name at the start of a stream.
pub(crate) fn sniff(data: &[u8]) -> Sniffed {
    match data.first() {
        None => Sniffed::NeedMore,
        Some(0x16) => match tls(data, false) {
            Inspection::Found {
                name: Some(name), ..
            } => Sniffed::Host(name),
            Inspection::More => Sniffed::NeedMore,
            _ => Sniffed::Nothing,
        },
        Some(b) if b.is_ascii_uppercase() => http(data),
        Some(_) => Sniffed::Nothing,
    }
}

fn host(name: &[u8]) -> Sniffed {
    let Ok(text) = std::str::from_utf8(name) else {
        return Sniffed::Nothing;
    };
    let text = text.trim_end_matches('.');
    // An IP literal is not a domain.
    if text.parse::<std::net::IpAddr>().is_ok() {
        return Sniffed::Nothing;
    }
    match DomainName::new(text) {
        Ok(name) => Sniffed::Host(name),
        Err(_) => Sniffed::Nothing,
    }
}

const METHODS: [&[u8]; 9] = [
    b"GET ",
    b"POST ",
    b"HEAD ",
    b"PUT ",
    b"DELETE ",
    b"OPTIONS ",
    b"PATCH ",
    b"CONNECT ",
    b"TRACE ",
];

fn http(data: &[u8]) -> Sniffed {
    let method = METHODS
        .iter()
        .any(|m| data.starts_with(m) || (data.len() < m.len() && m.starts_with(data)));
    if !method {
        return Sniffed::Nothing;
    }
    http_host(data)
}

pub(crate) fn http_host(data: &[u8]) -> Sniffed {
    let Some(end) = find(data, b"\r\n\r\n") else {
        return if data.len() >= MAX_SNIFF {
            Sniffed::Nothing
        } else {
            Sniffed::NeedMore
        };
    };
    for line in data[..end].split(|&b| b == b'\n').skip(1) {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        let Some(colon) = line.iter().position(|&b| b == b':') else {
            continue;
        };
        if !line[..colon].eq_ignore_ascii_case(b"host") {
            continue;
        }
        let value = trim(&line[colon + 1..]);
        // Strip a port; an IPv6 literal is in brackets and is not a name.
        if value.first() == Some(&b'[') {
            return Sniffed::Nothing;
        }
        let name = match value.iter().rposition(|&b| b == b':') {
            Some(at) => &value[..at],
            None => value,
        };
        return host(name);
    }
    Sniffed::Nothing
}

fn trim(mut s: &[u8]) -> &[u8] {
    while let [b' ' | b'\t', rest @ ..] = s {
        s = rest;
    }
    while let [rest @ .., b' ' | b'\t'] = s {
        s = rest;
    }
    s
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// Reads a TLS ClientHello, which may span several records.
fn tls(data: &[u8], require_valid: bool) -> Inspection {
    // Reassemble handshake bytes from consecutive handshake records.
    let mut handshake = Vec::new();
    let mut rest = data;
    loop {
        if rest.len() < 5 {
            break;
        }
        if rest[0] != 0x16 || rest[1] != 0x03 || (require_valid && rest[2] > 3) {
            return Inspection::Miss;
        }
        let len = usize::from(u16::from_be_bytes([rest[3], rest[4]]));
        if len == 0 || len > 1 << 14 {
            return Inspection::Miss;
        }
        let available = (rest.len() - 5).min(len);
        handshake.extend_from_slice(&rest[5..5 + available]);
        if available < len
            || (require_valid && hello_length(&handshake).is_some_and(|n| handshake.len() >= n))
        {
            break;
        }
        rest = &rest[5 + len..];
    }
    let Some(total) = hello_length(&handshake) else {
        return more(data);
    };
    if handshake[0] != 0x01 {
        return Inspection::Miss;
    }
    if handshake.len() < total {
        return more(data);
    }
    let body = &handshake[4..total];
    let sni = client_hello(body);
    if require_valid && !valid_client_hello(body) {
        return Inspection::Miss;
    }
    Inspection::Found {
        protocol: Protocol::Tls,
        name: sni.and_then(|s| sniffed_name(host(s))),
    }
}

fn hello_length(bytes: &[u8]) -> Option<usize> {
    let [_, hi, mid, lo, ..] = bytes else {
        return None;
    };
    Some(4 + ((usize::from(*hi) << 16) | (usize::from(*mid) << 8) | usize::from(*lo)))
}

fn more(data: &[u8]) -> Inspection {
    if data.len() >= MAX_SNIFF {
        Inspection::Miss
    } else {
        Inspection::More
    }
}

/// What the bytes at the start of a stream establish.
pub(crate) enum Inspection {
    Found {
        protocol: Protocol,
        name: Option<DomainName>,
    },
    More,
    Miss,
}

pub(crate) fn sniffed_name(result: Sniffed) -> Option<DomainName> {
    match result {
        Sniffed::Host(name) => Some(name),
        _ => None,
    }
}

impl Inspection {
    fn found(protocol: Protocol) -> Self {
        Self::Found {
            protocol,
            name: None,
        }
    }
}

/// Recognizes stream protocols starting at the first byte.
pub(crate) fn stream_protocol(data: &[u8]) -> Inspection {
    let tls = if data.first() == Some(&0x16) {
        tls(data, true)
    } else {
        Inspection::Miss
    };
    let mut pending = false;
    for result in [
        tls,
        http_protocol(data),
        bittorrent(data),
        stun(data, false),
        dns_stream(data),
    ] {
        match result {
            Inspection::Found { .. } => return result,
            Inspection::More => pending = true,
            Inspection::Miss => {}
        }
    }
    if pending {
        more(data)
    } else {
        Inspection::Miss
    }
}

fn http_protocol(data: &[u8]) -> Inspection {
    // HTTP/1.x request line: method SP request-target SP HTTP-version CRLF.
    let line_end = find(data, b"\r\n");
    let line = &data[..line_end.unwrap_or(data.len())];
    let mut fields = line
        .strip_suffix(b"\r")
        .unwrap_or(line)
        .split(|&b| b == b' ');
    let method_byte = |b: u8| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b);
    let method = fields.next().unwrap_or_default();
    if !method.iter().copied().all(method_byte) || (method.is_empty() && !data.is_empty()) {
        return Inspection::Miss;
    }
    let target = fields.next();
    let version = fields.next();
    if fields.next().is_some() || target.is_some_and(|s| !s.iter().all(u8::is_ascii_graphic)) {
        return Inspection::Miss;
    }
    const VERSION: &[u8] = b"HTTP/1.";
    let complete_version = |v: &[u8]| {
        v.strip_prefix(VERSION)
            .is_some_and(|tail| matches!(tail, [b'0'..=b'9']))
    };
    let Some(_) = line_end else {
        return if version.is_none_or(|s| VERSION.starts_with(s) || complete_version(s)) {
            more(data)
        } else {
            Inspection::Miss
        };
    };
    if target.is_none_or(|s| s.is_empty()) || !version.is_some_and(complete_version) {
        return Inspection::Miss;
    }
    Inspection::Found {
        protocol: Protocol::Http,
        name: sniffed_name(http_host(data)),
    }
}

fn bittorrent(data: &[u8]) -> Inspection {
    const MAGIC: &[u8] = b"\x13BitTorrent protocol";
    const HANDSHAKE: usize = 68;
    if data.starts_with(MAGIC) && data.len() >= HANDSHAKE {
        Inspection::found(Protocol::Bittorrent)
    } else if MAGIC.starts_with(data) || data.starts_with(MAGIC) {
        Inspection::More
    } else {
        Inspection::Miss
    }
}

fn dns_stream(data: &[u8]) -> Inspection {
    let Some(size) = data.get(..2) else {
        return Inspection::More;
    };
    let size = usize::from(u16::from_be_bytes([size[0], size[1]]));
    let body = &data[2..];
    if !(17..=MAX_SNIFF - 2).contains(&size) || !dns_query_prefix(body) {
        return Inspection::Miss;
    }
    let Some(message) = body.get(..size) else {
        return Inspection::More;
    };
    if dns_query(message) {
        Inspection::found(Protocol::Dns)
    } else {
        Inspection::Miss
    }
}

fn dns_query_prefix(data: &[u8]) -> bool {
    // Standard queries with at least one question. Responses, other opcodes
    // and reserved header bits are not evidence of a query.
    data.get(2).is_none_or(|b| b & 0xfe == 0)
        && data.get(3).is_none_or(|b| b & 0xcf == 0)
        && data.get(4..6).is_none_or(|n| n != [0, 0])
}

fn dns_query(data: &[u8]) -> bool {
    if data.len() < 17 || !dns_query_prefix(data) {
        return false;
    }
    let questions = usize::from(u16::from_be_bytes([data[4], data[5]]));
    if questions > (data.len() - 12) / 5 {
        return false;
    }
    let mut decoder = BinDecoder::new(data);
    Message::read(&mut decoder).is_ok() && decoder.is_empty()
}

fn stun(data: &[u8], datagram: bool) -> Inspection {
    const COOKIE: &[u8] = b"\x21\x12\xa4\x42";
    if data.first().is_some_and(|b| b & 0xc0 != 0)
        || data.get(3).is_some_and(|b| b & 3 != 0)
        || !COOKIE.starts_with(data.get(4..data.len().min(8)).unwrap_or_default())
    {
        return Inspection::Miss;
    }
    let Some(header) = data.get(..20) else {
        return more(data);
    };
    let kind = u16::from_be_bytes([header[0], header[1]]);
    let len = usize::from(u16::from_be_bytes([header[2], header[3]]));
    if kind & 0x3eef == 0 || (datagram && data.len() != 20 + len) {
        return Inspection::Miss;
    }
    let Some(mut attrs) = data.get(20..20 + len) else {
        return more(data);
    };
    while !attrs.is_empty() {
        let size = usize::from(u16::from_be_bytes([attrs[2], attrs[3]]));
        let Some(rest) = attrs.get(4 + size.next_multiple_of(4)..) else {
            return Inspection::Miss;
        };
        attrs = rest;
    }
    Inspection::found(Protocol::Stun)
}

pub(crate) fn datagram_protocol(data: &[u8]) -> Option<Protocol> {
    if matches!(stun(data, true), Inspection::Found { .. }) {
        Some(Protocol::Stun)
    } else if dns_query(data) {
        Some(Protocol::Dns)
    } else if utp(data) || dht(data).is_some() {
        Some(Protocol::Bittorrent)
    } else {
        None
    }
}

/// uTP v1 has a 20-byte header, followed by a chain of extensions.
fn utp(data: &[u8]) -> bool {
    let Some(header) = data.get(..20) else {
        return false;
    };
    let kind = header[0] >> 4;
    if header[0] & 0xf != 1 || kind > 4 {
        return false;
    }
    let mut next = header[1];
    let mut rest = &data[20..];
    while next != 0 {
        let [following, size, body @ ..] = rest else {
            return false;
        };
        if next == 1 && (*size < 4 || *size % 4 != 0) {
            return false;
        }
        let Some(tail) = body.get(usize::from(*size)..) else {
            return false;
        };
        next = *following;
        rest = tail;
    }
    // Only DATA carries payload, and SYN has no acknowledged packet yet.
    (kind == 0 || rest.is_empty()) && (kind != 4 || header[18..20] == [0, 0])
}

/// Validates the KRPC envelope and identifies a DHT message by its fields.
fn dht(data: &[u8]) -> Option<()> {
    let mut dictionary = data.strip_prefix(b"d")?;
    let (mut tx, mut kind, mut query, mut args, mut reply, mut error) =
        (None, None, None, None, None, None);
    while dictionary != b"e" {
        let key = bencoded_string(&mut dictionary)?;
        let value = bencoded_value(&mut dictionary, 0)?;
        match key {
            b"t" => tx = bencoded_string(&mut { value }),
            b"y" => kind = bencoded_string(&mut { value }),
            b"q" => query = bencoded_string(&mut { value }),
            b"a" => args = Some(value),
            b"r" => reply = Some(value),
            b"e" => error = Some(value),
            _ => {}
        }
    }
    if tx?.is_empty() {
        return None;
    }
    let fields = match kind? {
        b"q" if query.is_some_and(|q| !q.is_empty()) => args?,
        b"r" => reply?,
        b"e" => {
            let mut list = error?.strip_prefix(b"li")?;
            let end = list.iter().position(|&b| b == b'e')?;
            let code = std::str::from_utf8(&list[..end])
                .ok()?
                .parse::<u16>()
                .ok()?;
            list = &list[end + 1..];
            bencoded_string(&mut list)?;
            return (list == b"e" && (201..=204).contains(&code)).then_some(());
        }
        _ => return None,
    };
    let mut fields = fields.strip_prefix(b"d")?;
    while fields != b"e" {
        let key = bencoded_string(&mut fields)?;
        let mut value = bencoded_value(&mut fields, 0)?;
        if key == b"id" {
            return (bencoded_string(&mut value)?.len() == 20).then_some(());
        }
    }
    None
}

fn bencoded_string<'a>(data: &mut &'a [u8]) -> Option<&'a [u8]> {
    let colon = data.iter().take(6).position(|&b| b == b':')?;
    let digits = &data[..colon];
    if !digits.iter().all(u8::is_ascii_digit) || (colon > 1 && digits[0] == b'0') {
        return None;
    }
    let size = std::str::from_utf8(digits).ok()?.parse::<usize>().ok()?;
    let body = &data[colon + 1..];
    let (value, rest) = body.split_at_checked(size)?;
    *data = rest;
    Some(value)
}

fn bencoded_value<'a>(data: &mut &'a [u8], depth: u8) -> Option<&'a [u8]> {
    if depth == 8 {
        return None;
    }
    let start = *data;
    match *start.first()? {
        kind @ (b'd' | b'l') => {
            *data = &start[1..];
            while *data.first()? != b'e' {
                if kind == b'd' {
                    bencoded_string(data)?;
                }
                bencoded_value(data, depth + 1)?;
            }
            *data = &data[1..];
        }
        b'i' => {
            let end = start.iter().position(|&b| b == b'e')?;
            std::str::from_utf8(&start[1..end])
                .ok()?
                .parse::<i64>()
                .ok()?;
            *data = &start[end + 1..];
        }
        b'0'..=b'9' => {
            bencoded_string(data)?;
        }
        _ => return None,
    }
    Some(&start[..start.len() - data.len()])
}

fn valid_client_hello(body: &[u8]) -> bool {
    let mut r = Reader(body);
    let Some([3, 0..=3, ..]) = r.take(34) else {
        return false;
    };
    if !r.vec8().is_some_and(|id| id.len() <= 32)
        || !r.vec16().is_some_and(|s| !s.is_empty() && s.len() % 2 == 0)
        || r.vec8().is_none_or(|s| s.is_empty())
    {
        return false;
    }
    if r.0.is_empty() {
        return true;
    }
    let Some(mut extensions) = r.vec16().map(Reader) else {
        return false;
    };
    while !extensions.0.is_empty() {
        if extensions.u16().is_none() || extensions.vec16().is_none() {
            return false;
        }
    }
    r.0.is_empty()
}

/// The host name in a ClientHello body (the handshake message without its
/// four-byte header).
pub(crate) fn client_hello_host(body: &[u8]) -> Sniffed {
    client_hello(body).map_or(Sniffed::Nothing, host)
}

/// A ClientHello TLS record naming `server`, for tests.
#[cfg(test)]
pub(crate) fn client_hello_handshake_record(server: &str) -> Vec<u8> {
    tests::client_hello_bytes(server)
}

/// A minimal ClientHello handshake message (no record header) with the
/// given server name, for tests.
#[cfg(test)]
pub(crate) fn client_hello_handshake(server: &str) -> Vec<u8> {
    tests::client_hello_bytes(server)[5..].to_vec()
}

/// Cursor over a ClientHello body.
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        if self.0.len() < n {
            return None;
        }
        let (head, tail) = self.0.split_at(n);
        self.0 = tail;
        Some(head)
    }
    fn u8(&mut self) -> Option<usize> {
        self.take(1).map(|b| usize::from(b[0]))
    }
    fn u16(&mut self) -> Option<usize> {
        self.take(2)
            .map(|b| usize::from(u16::from_be_bytes([b[0], b[1]])))
    }
    fn vec8(&mut self) -> Option<&'a [u8]> {
        let n = self.u8()?;
        self.take(n)
    }
    fn vec16(&mut self) -> Option<&'a [u8]> {
        let n = self.u16()?;
        self.take(n)
    }
}

/// What a stream's first data says: a TLS ClientHello's server name and
/// offered application protocols, or a plaintext HTTP request's `Host`.
/// `None` when the data is neither, or too little of it arrived.
pub(crate) fn handshake(data: &[u8]) -> Option<rivulet_control::types::FlowHandshake> {
    match *data.first()? {
        0x16 => hello(&tls_body(data)?, false),
        b if b.is_ascii_uppercase() && METHODS.iter().any(|m| data.starts_with(m)) => {
            let end = find(data, b"\r\n\r\n").unwrap_or(data.len());
            let host = data[..end]
                .split(|&b| b == b'\n')
                .skip(1)
                .map(|line| line.strip_suffix(b"\r").unwrap_or(line))
                .find_map(|line| {
                    let colon = line.iter().position(|&b| b == b':')?;
                    line[..colon]
                        .eq_ignore_ascii_case(b"host")
                        .then(|| trim(&line[colon + 1..]))
                })
                .filter(|value| !value.is_empty() && value.len() <= 255)
                .and_then(|value| std::str::from_utf8(value).ok())?;
            Some(rivulet_control::types::FlowHandshake {
                host: Some(host.to_owned()),
                ..Default::default()
            })
        }
        _ => None,
    }
}

/// The ClientHello handshake body in the TLS records at the start of
/// `data`, when all of it is there.
fn tls_body(data: &[u8]) -> Option<Vec<u8>> {
    let mut handshake = Vec::new();
    let mut rest = data;
    while rest.len() >= 5 && rest[0] == 0x16 {
        let len = usize::from(u16::from_be_bytes([rest[3], rest[4]]));
        let available = (rest.len() - 5).min(len);
        handshake.extend_from_slice(&rest[5..5 + available]);
        if hello_length(&handshake).is_some_and(|n| handshake.len() >= n) || available < len {
            break;
        }
        rest = &rest[5 + len..];
    }
    let total = hello_length(&handshake)?;
    (handshake[0] == 0x01 && handshake.len() >= total).then(|| handshake[4..total].to_vec())
}

/// The server name and offered application protocols of a ClientHello
/// body; `quic` when it came in QUIC Initial packets.
pub(crate) fn hello(body: &[u8], quic: bool) -> Option<rivulet_control::types::FlowHandshake> {
    let sni = client_hello(body).and_then(|name| std::str::from_utf8(name).ok());
    let alpn = client_hello_alpn(body);
    (sni.is_some() || !alpn.is_empty()).then(|| rivulet_control::types::FlowHandshake {
        sni: sni.map(str::to_owned),
        alpn,
        host: None,
        quic,
    })
}

/// The protocols of the `application_layer_protocol_negotiation`
/// extension, in the client's order.
fn client_hello_alpn(body: &[u8]) -> Vec<String> {
    let parse = || -> Option<Vec<String>> {
        let mut r = Reader(body);
        r.take(2 + 32)?;
        r.vec8()?;
        r.vec16()?;
        r.vec8()?;
        let mut extensions = Reader(r.vec16()?);
        while !extensions.0.is_empty() {
            let kind = extensions.u16()?;
            let data = extensions.vec16()?;
            if kind != 16 {
                continue;
            }
            let mut list = Reader(Reader(data).vec16()?);
            let mut protocols = Vec::new();
            while !list.0.is_empty() {
                let name = list.vec8()?;
                protocols.push(String::from_utf8_lossy(name).into_owned());
            }
            return Some(protocols);
        }
        Some(Vec::new())
    };
    parse().unwrap_or_default()
}

/// The `server_name` extension's host name.
fn client_hello(body: &[u8]) -> Option<&[u8]> {
    let mut r = Reader(body);
    r.take(2 + 32)?; // version, random
    r.vec8()?; // session id
    r.vec16()?; // cipher suites
    r.vec8()?; // compression methods
    let mut extensions = Reader(r.vec16()?);
    while !extensions.0.is_empty() {
        let kind = extensions.u16()?;
        let data = extensions.vec16()?;
        if kind != 0 {
            continue;
        }
        let mut list = Reader(Reader(data).vec16()?);
        while !list.0.is_empty() {
            let name_type = list.u8()?;
            let name = list.vec16()?;
            if name_type == 0 {
                return Some(name);
            }
        }
    }
    None
}

#[cfg(test)]
#[path = "../../core/tests/support/damage.rs"]
mod damage;

#[cfg(test)]
mod tests {
    use super::*;

    fn name(s: &str) -> Sniffed {
        Sniffed::Host(DomainName::new(s).unwrap())
    }

    /// The first bytes of a connection are whatever an application, or a
    /// device in the local network, sends.
    #[test]
    fn damaged_beginnings_are_no_trouble() {
        use crate::quic::{QuicSniffer, seal_initial};
        let whole = client_hello_handshake("www.example.test");
        let mut dns = vec![0, 1, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0];
        dns.extend_from_slice(b"\x03www\x07example\x04test\0\0\x01\0\x01");
        let mut stun = vec![0, 1, 0, 8, 0x21, 0x12, 0xa4, 0x42];
        stun.extend_from_slice(&[7; 12]);
        stun.extend_from_slice(&[0x80, 0x22, 0, 4, 1, 2, 3, 4]);
        let samples = [
            client_hello_bytes("www.example.test"),
            b"GET / HTTP/1.1\r\nHost: www.example.test\r\n\r\n".to_vec(),
            b"\x13BitTorrent protocol\0\0\0\0\0\0\0\0".to_vec(),
            b"d1:ad2:id20:aaaaaaaaaaaaaaaaaaaae1:q4:ping1:t2:aa1:y1:qe".to_vec(),
            [&(dns.len() as u16).to_be_bytes()[..], &dns].concat(),
            dns,
            stun,
            seal_initial(1, &[1, 2, 3, 4, 5, 6, 7, 8], 0, 0, &whole),
        ];
        let mut damage = damage::Damage::new(3);
        for good in &samples {
            for _ in 0..2000 {
                let bytes = damage.of(good);
                sniff(&bytes);
                super::http_host(&bytes);
                stream_protocol(&bytes);
                datagram_protocol(&bytes);
                handshake(&bytes);
                hello_length(&bytes);
                let mut quic = QuicSniffer::default();
                quic.push(&bytes);
                quic.push(good);
            }
        }
        // Behind the seal, which anybody can make.
        for _ in 0..2000 {
            let crypto = damage.of(&whole);
            let offset = [0, 1, 1000, (1 << 30) - 1][damage.below(4)];
            let mut quic = QuicSniffer::default();
            quic.push(&seal_initial(1, &[1; 8], 0, offset, &crypto));
            quic.push(&seal_initial(1, &[1; 8], 1, 0, &whole));
            client_hello_host(&crypto);
            hello(&crypto, true);
        }
    }

    /// A minimal ClientHello with the given server name, in one record.
    pub(crate) fn client_hello_bytes(server: &str) -> Vec<u8> {
        hello_with_alpn(server, &[])
    }

    /// A ClientHello record naming `server` and offering `alpn`.
    fn hello_with_alpn(server: &str, alpn: &[&str]) -> Vec<u8> {
        let mut sni = Vec::new();
        let entry_len = 3 + server.len();
        sni.extend_from_slice(&(entry_len as u16).to_be_bytes());
        sni.push(0);
        sni.extend_from_slice(&(server.len() as u16).to_be_bytes());
        sni.extend_from_slice(server.as_bytes());
        let mut ext = Vec::new();
        // An unrelated extension first.
        ext.extend_from_slice(&[0x00, 0x2b, 0x00, 0x03, 0x02, 0x03, 0x04]);
        ext.extend_from_slice(&[0x00, 0x00]);
        ext.extend_from_slice(&(sni.len() as u16).to_be_bytes());
        ext.extend_from_slice(&sni);
        if !alpn.is_empty() {
            let mut list = Vec::new();
            for name in alpn {
                list.push(name.len() as u8);
                list.extend_from_slice(name.as_bytes());
            }
            ext.extend_from_slice(&[0x00, 0x10]);
            ext.extend_from_slice(&((list.len() + 2) as u16).to_be_bytes());
            ext.extend_from_slice(&(list.len() as u16).to_be_bytes());
            ext.extend_from_slice(&list);
        }
        let mut body = vec![0x03, 0x03];
        body.extend_from_slice(&[7; 32]);
        body.push(0); // session id
        body.extend_from_slice(&[0x00, 0x02, 0x13, 0x01]); // one suite
        body.extend_from_slice(&[0x01, 0x00]); // null compression
        body.extend_from_slice(&(ext.len() as u16).to_be_bytes());
        body.extend_from_slice(&ext);
        let mut hs = vec![0x01];
        hs.extend_from_slice(&(body.len() as u32).to_be_bytes()[1..]);
        hs.extend_from_slice(&body);
        let mut record = vec![0x16, 0x03, 0x01];
        record.extend_from_slice(&(hs.len() as u16).to_be_bytes());
        record.extend_from_slice(&hs);
        record
    }

    #[test]
    fn handshakes_keep_the_name_and_offered_protocols() {
        let tls = hello_with_alpn("camo.example.test", &["h2", "http/1.1"]);
        let seen = handshake(&tls).unwrap();
        assert_eq!(seen.sni.as_deref(), Some("camo.example.test"));
        assert_eq!(seen.alpn, ["h2", "http/1.1"]);
        assert!(seen.host.is_none() && !seen.quic);
        // Without ALPN, only the name.
        let seen = handshake(&client_hello_bytes("a.test")).unwrap();
        assert!(seen.alpn.is_empty());
        // Half a ClientHello says nothing.
        assert!(handshake(&tls[..tls.len() / 2]).is_none());
        let http = handshake(b"GET / HTTP/1.1\r\nHost: 192.0.2.1:8080\r\n\r\n").unwrap();
        assert_eq!(http.host.as_deref(), Some("192.0.2.1:8080"));
        assert!(http.sni.is_none());
        assert!(handshake(b"GET / HTTP/1.1\r\nAccept: */*\r\n\r\n").is_none());
        assert!(handshake(b"\x00\x01binary").is_none());
    }

    const DNS_QUERY: &[u8] =
        b"\xab\xcd\x01\x00\x00\x01\x00\x00\x00\x00\x00\x00\x07example\x04test\x00\x00\x01\x00\x01";
    const STUN_REQUEST: &[u8] = b"\x00\x01\x00\x00\x21\x12\xa4\x42abcdefghijkl";

    #[test]
    fn stream_protocols_reassemble_prefixes() {
        let mut tls = client_hello_bytes("example.test");
        let hello_len = tls.len();
        // A TLS record after a complete ClientHello does not invalidate it.
        tls.extend_from_slice(b"\x17\x03\x03\x00\x01z");
        assert!(matches!(
            stream_protocol(&tls),
            Inspection::Found {
                protocol: Protocol::Tls,
                ..
            }
        ));
        tls.truncate(hello_len);
        let mut bt = b"\x13BitTorrent protocol".to_vec();
        bt.resize(68, 0);
        let mut dns = (DNS_QUERY.len() as u16).to_be_bytes().to_vec();
        dns.extend(DNS_QUERY);
        let http = b"PROPFIND / HTTP/1.1\r\n";
        for (packet, expected) in [
            (tls.as_slice(), Protocol::Tls),
            (http.as_slice(), Protocol::Http),
            (bt.as_slice(), Protocol::Bittorrent),
            (dns.as_slice(), Protocol::Dns),
            (STUN_REQUEST, Protocol::Stun),
        ] {
            for cut in 0..packet.len() {
                assert!(
                    matches!(stream_protocol(&packet[..cut]), Inspection::More),
                    "{expected:?} at {cut}"
                );
            }
            assert!(
                matches!(stream_protocol(packet), Inspection::Found { protocol, .. } if protocol == expected)
            );
        }
    }

    #[test]
    fn malformed_streams_do_not_identify_a_protocol() {
        let mut tls = client_hello_bytes("example.test");
        tls[9] = 0;
        let mut bt = b"\x13BitTorrent protocok".to_vec();
        bt.resize(68, 0xff);
        let mut dns = (DNS_QUERY.len() as u16).to_be_bytes().to_vec();
        dns.extend(DNS_QUERY);
        dns[4] |= 0x80; // Response.
        let mut stun = STUN_REQUEST.to_vec();
        stun[7] ^= 1;
        for packet in [&tls[..], b"GET / HTTP/2.0\r\n", &bt, &dns, &stun] {
            assert!(
                !matches!(stream_protocol(packet), Inspection::Found { .. }),
                "{packet:?}"
            );
        }
    }

    #[test]
    fn datagram_protocols_validate_whole_datagrams() {
        let utp = [
            0x41, 0, 0, 1, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0,
        ];
        let dht = b"d1:ad2:id20:01234567890123456789e1:q4:ping1:t2:aa1:y1:qe";
        for (packet, expected) in [
            (DNS_QUERY, Protocol::Dns),
            (STUN_REQUEST, Protocol::Stun),
            (&utp, Protocol::Bittorrent),
            (dht.as_slice(), Protocol::Bittorrent),
        ] {
            assert_eq!(datagram_protocol(packet), Some(expected));
            for cut in 0..packet.len() {
                assert_eq!(
                    datagram_protocol(&packet[..cut]),
                    None,
                    "{expected:?} at {cut}"
                );
            }
        }
        let mut bad_utp = utp;
        bad_utp[1] = 1; // Extension without its header.
        assert_eq!(datagram_protocol(&bad_utp), None);
        assert_eq!(datagram_protocol(b"d1:x8:1:y1:qxx1:t2:aae"), None);
        let mut bad_dns = DNS_QUERY.to_vec();
        bad_dns[12] = 63; // Label overruns the datagram.
        assert_eq!(datagram_protocol(&bad_dns), None);
        let mut bad_stun = STUN_REQUEST.to_vec();
        bad_stun[3] = 4; // Missing attribute.
        assert_eq!(datagram_protocol(&bad_stun), None);
    }

    #[test]
    fn tls_server_name() {
        let hello = client_hello_bytes("www.example.com");
        assert_eq!(sniff(&hello), name("www.example.com"));
        // Partial data asks for more, at any cut.
        for cut in [1, 4, 5, 9, 40, hello.len() - 1] {
            assert_eq!(sniff(&hello[..cut]), Sniffed::NeedMore, "cut at {cut}");
        }
        // Split across two records.
        let hs = &hello[5..];
        let (a, b) = hs.split_at(30);
        let mut two = vec![0x16, 0x03, 0x01];
        two.extend_from_slice(&(a.len() as u16).to_be_bytes());
        two.extend_from_slice(a);
        two.extend_from_slice(&[0x16, 0x03, 0x01]);
        two.extend_from_slice(&(b.len() as u16).to_be_bytes());
        two.extend_from_slice(b);
        assert_eq!(sniff(&two), name("www.example.com"));
        // An IP literal in SNI is no name.
        assert_eq!(sniff(&client_hello_bytes("192.0.2.1")), Sniffed::Nothing);
        // Not a ClientHello.
        assert_eq!(
            sniff(&[0x16, 0x03, 0x03, 0x00, 0x04, 0x02, 0, 0, 0]),
            Sniffed::Nothing
        );
    }

    #[test]
    fn http_host() {
        assert_eq!(
            sniff(b"GET / HTTP/1.1\r\nUser-Agent: x\r\nhost: Example.COM:8080\r\n\r\n"),
            name("example.com")
        );
        assert_eq!(sniff(b"GE"), Sniffed::NeedMore);
        assert_eq!(sniff(b"GET / HTTP/1.1\r\nHost: a.test"), Sniffed::NeedMore);
        assert_eq!(sniff(b"GET / HTTP/1.1\r\n\r\n"), Sniffed::Nothing);
        assert_eq!(
            sniff(b"GET / HTTP/1.1\r\nHost: [::1]:80\r\n\r\n"),
            Sniffed::Nothing
        );
        assert_eq!(sniff(b"SSH-2.0-OpenSSH\r\n"), Sniffed::Nothing);
        assert_eq!(sniff(b"\x00\x01binary"), Sniffed::Nothing);
    }
}
