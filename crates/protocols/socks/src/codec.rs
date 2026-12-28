//! SOCKS5 wire encoding (RFC 1928, RFC 1929).
use rivulet_core::{
    addr::{Target, wire},
    error::{FlowError, FlowErrorKind},
};
use std::net::SocketAddr;

pub(crate) const VERSION: u8 = 5;
pub(crate) const AUTH_VERSION: u8 = 1;

pub(crate) const METHOD_NONE: u8 = 0x00;
pub(crate) const METHOD_PASSWORD: u8 = 0x02;
pub(crate) const METHOD_UNACCEPTABLE: u8 = 0xff;

pub(crate) const CMD_CONNECT: u8 = 1;
pub(crate) const CMD_BIND: u8 = 2;
pub(crate) const CMD_UDP_ASSOCIATE: u8 = 3;

/// Reply codes (RFC 1928 section 6).
pub(crate) mod reply {
    pub(crate) const SUCCEEDED: u8 = 0x00;
    pub(crate) const GENERAL_FAILURE: u8 = 0x01;
    pub(crate) const NOT_ALLOWED: u8 = 0x02;
    pub(crate) const NETWORK_UNREACHABLE: u8 = 0x03;
    pub(crate) const HOST_UNREACHABLE: u8 = 0x04;
    pub(crate) const CONNECTION_REFUSED: u8 = 0x05;
    pub(crate) const TTL_EXPIRED: u8 = 0x06;
    pub(crate) const COMMAND_NOT_SUPPORTED: u8 = 0x07;
    pub(crate) const ADDRESS_NOT_SUPPORTED: u8 = 0x08;
}

/// Translates an engine failure into the SOCKS5 reply code the client sees.
pub(crate) fn reply_code(kind: FlowErrorKind) -> u8 {
    match kind {
        FlowErrorKind::Refused => reply::CONNECTION_REFUSED,
        FlowErrorKind::Timeout | FlowErrorKind::Dns => reply::HOST_UNREACHABLE,
        // An upstream proxy refusing our credentials: the client's own
        // were fine, so not "authentication failed" but "not allowed".
        FlowErrorKind::Rejected | FlowErrorKind::Auth => reply::NOT_ALLOWED,
        FlowErrorKind::Unsupported => reply::COMMAND_NOT_SUPPORTED,
        _ => reply::GENERAL_FAILURE,
    }
}

/// Translates a failure reply from an upstream server into an error. Codes
/// that have a [`reply_code`] counterpart map back to it, so a refusal passes
/// through a chain of SOCKS5 proxies unchanged.
pub(crate) fn reply_error(code: u8) -> FlowError {
    let (kind, what) = match code {
        reply::GENERAL_FAILURE => (FlowErrorKind::Io, "general failure"),
        reply::NOT_ALLOWED => (FlowErrorKind::Rejected, "connection not allowed by ruleset"),
        reply::NETWORK_UNREACHABLE => (FlowErrorKind::Io, "network unreachable"),
        reply::HOST_UNREACHABLE => (FlowErrorKind::Timeout, "host unreachable"),
        reply::CONNECTION_REFUSED => (FlowErrorKind::Refused, "connection refused"),
        reply::TTL_EXPIRED => (FlowErrorKind::Timeout, "TTL expired"),
        reply::COMMAND_NOT_SUPPORTED => (FlowErrorKind::Unsupported, "command not supported"),
        reply::ADDRESS_NOT_SUPPORTED => (FlowErrorKind::Unsupported, "address type not supported"),
        _ => (FlowErrorKind::Protocol, "unknown reply code"),
    };
    FlowError::new(
        kind,
        format!("SOCKS5 server answered {what} (0x{code:02x})"),
    )
}

/// Longest encoded address: ATYP, length, 255-byte domain, port.
pub(crate) const MAX_ADDR_LEN: usize = wire::MAX_LEN;
/// Longest UDP request header: RSV, FRAG and the longest address.
pub(crate) const MAX_UDP_HEADER: usize = 3 + MAX_ADDR_LEN;

/// A reply is at most VER, REP, RSV and an IPv6 address.
pub(crate) const MAX_REPLY: usize = 3 + 1 + 16 + 2;

/// Encodes a request reply carrying `bound` as BND.ADDR and BND.PORT.
pub(crate) fn encode_reply(code: u8, bound: SocketAddr) -> ([u8; MAX_REPLY], usize) {
    let mut out = [0; MAX_REPLY];
    out[..3].copy_from_slice(&[VERSION, code, 0]);
    let n = 3 + encode_socket(&mut out[3..], bound);
    (out, n)
}

/// Encodes a numeric address into `out`, returning its length.
fn encode_socket(out: &mut [u8], addr: SocketAddr) -> usize {
    wire::encode(wire::SOCKS, &Target::Socket(addr), out)
}

/// Encodes a destination into `out` (at least [`MAX_ADDR_LEN`] bytes),
/// returning its length.
pub(crate) fn encode_target(out: &mut [u8], target: &Target) -> usize {
    wire::encode(wire::SOCKS, target, out)
}

/// Why an encoded address was refused.
pub(crate) type AddrError = wire::DecodeError;

/// Parses ATYP, DST.ADDR and DST.PORT from the start of `input`, returning the
/// destination and the number of bytes it occupies.
pub(crate) fn parse_target(input: &[u8]) -> Result<(Target, usize), AddrError> {
    wire::decode(wire::SOCKS, input)
}

/// Parses a UDP request header (RFC 1928 section 7), returning the
/// destination and the header length. `Ok(None)` marks a fragment, which is
/// dropped because reassembly is not supported.
pub(crate) fn parse_udp_header(packet: &[u8]) -> Result<Option<(Target, usize)>, AddrError> {
    if packet.len() < 4 {
        return Err(AddrError::Incomplete(4));
    }
    if packet[2] != 0 {
        return Ok(None);
    }
    let (target, len) = parse_target(&packet[3..])?;
    Ok(Some((target, 3 + len)))
}

/// Encodes a UDP request header for `peer` into `out`, returning its length.
pub(crate) fn encode_udp_header(out: &mut [u8; MAX_UDP_HEADER], peer: &Target) -> usize {
    out[..3].fill(0);
    3 + encode_target(&mut out[3..], peer)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rivulet_core::addr::DomainName;

    fn domain(name: &str, port: u16) -> Target {
        Target::Domain(DomainName::new(name).unwrap(), port)
    }

    #[test]
    fn udp_header_and_fragments() {
        let mut header = [0; MAX_UDP_HEADER];
        let n = encode_udp_header(&mut header, &domain("example.org", 443));
        assert_eq!(
            parse_udp_header(&header[..n]),
            Ok(Some((domain("example.org", 443), n)))
        );
        header[2] = 1;
        assert_eq!(parse_udp_header(&header[..n]), Ok(None));
    }

    #[test]
    fn reply_codes() {
        assert_eq!(reply_code(FlowErrorKind::Refused), 0x05);
        assert_eq!(reply_code(FlowErrorKind::Rejected), 0x02);
        assert_eq!(reply_code(FlowErrorKind::Auth), 0x02);
        assert_eq!(reply_code(FlowErrorKind::Io), 0x01);
        for code in [0x01, 0x02, 0x04, 0x05, 0x07] {
            assert_eq!(reply_code(reply_error(code).kind), code);
        }
        assert_eq!(reply_error(0x06).kind, FlowErrorKind::Timeout);
        assert_eq!(reply_error(0x08).kind, FlowErrorKind::Unsupported);
        assert_eq!(reply_error(0x42).kind, FlowErrorKind::Protocol);
        assert!(
            reply_error(0x05)
                .to_string()
                .contains("connection refused (0x05)")
        );
        let (out, n) = encode_reply(0, "[::ffff:1.2.3.4]:80".parse().unwrap());
        assert_eq!(&out[..n], &[5, 0, 0, 1, 1, 2, 3, 4, 0, 80]);
    }
}
