use quinn::VarInt;
use quinn_proto::coding::Codec;
use rivulet_core::{
    addr::{DomainName, Target},
    error::{FlowError, FlowErrorKind},
};
use rivulet_tls::crypto;
use std::{io, net::SocketAddr};
use tokio::io::{AsyncRead, AsyncReadExt};

const TCP_REQUEST: VarInt = VarInt::from_u32(0x401);
pub(crate) const MAX_ADDRESS: usize = 259;
const MAX_MESSAGE: usize = 4096;
const MAX_PADDING: usize = 4096;

pub(crate) fn format_target(target: &Target) -> String {
    match target {
        Target::Domain(name, port) => format!("{}:{port}", name.as_str()),
        Target::Socket(addr) => SocketAddr::new(addr.ip().to_canonical(), addr.port()).to_string(),
    }
}

pub(crate) fn parse_target(text: &str) -> Option<Target> {
    if let Ok(addr) = text.parse() {
        return Some(Target::Socket(addr));
    }
    let (host, port) = text.rsplit_once(':')?;
    Some(Target::Domain(
        DomainName::new(host).ok()?,
        port.parse().ok()?,
    ))
}

pub(crate) fn tcp_request(target: &Target) -> Vec<u8> {
    let target = format_target(target);
    let padding_len = 64 + (crypto::random_u64() % 449) as usize;
    let mut bytes = Vec::with_capacity(6 + target.len() + padding_len);
    TCP_REQUEST.encode(&mut bytes);
    VarInt::from_u32(target.len() as u32).encode(&mut bytes);
    bytes.extend_from_slice(target.as_bytes());
    VarInt::from_u32(padding_len as u32).encode(&mut bytes);
    let start = bytes.len();
    bytes.resize(start + padding_len, 0);
    crypto::random(&mut bytes[start..]);
    bytes
}

pub(crate) async fn tcp_response(recv: &mut (impl AsyncRead + Unpin)) -> Result<(), FlowError> {
    let (status, message) = read_response(recv)
        .await
        .map_err(|error| FlowError::new(FlowErrorKind::Protocol, error))?;
    match status {
        0 => Ok(()),
        1 => Err(FlowError::new(
            FlowErrorKind::Refused,
            format!(
                "Hysteria2 TCP request refused: {}",
                String::from_utf8_lossy(&message)
            ),
        )
        .with_destination_reply()),
        _ => Err(FlowError::new(
            FlowErrorKind::Protocol,
            "invalid Hysteria2 TCP response status",
        )),
    }
}

async fn read_response(recv: &mut (impl AsyncRead + Unpin)) -> io::Result<(u8, Vec<u8>)> {
    let status = recv.read_u8().await?;
    let len = read_length(recv, MAX_MESSAGE).await?;
    let mut message = vec![0; len];
    recv.read_exact(&mut message).await?;
    let padding = read_length(recv, MAX_PADDING).await?;
    recv.read_exact(&mut [0; MAX_PADDING][..padding]).await?;
    Ok((status, message))
}

async fn read_length(recv: &mut (impl AsyncRead + Unpin), max: usize) -> io::Result<usize> {
    let mut bytes = [0; VarInt::MAX_SIZE];
    bytes[0] = recv.read_u8().await?;
    let len = 1 << (bytes[0] >> 6);
    recv.read_exact(&mut bytes[1..len]).await?;
    let value = VarInt::decode(&mut bytes.as_slice())
        .expect("complete varint")
        .into_inner();
    if value > max as u64 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Hysteria2 TCP response field is too long",
        ));
    }
    Ok(value as usize)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tcp_request_encodes_ipv6_address_and_bounded_padding() {
        let peer = Target::Socket("[2001:db8::1]:443".parse().unwrap());
        let request = tcp_request(&peer);
        let mut bytes = request.as_slice();
        assert_eq!(VarInt::decode(&mut bytes).unwrap(), TCP_REQUEST);
        let len = VarInt::decode(&mut bytes).unwrap().into_inner() as usize;
        assert_eq!(&bytes[..len], b"[2001:db8::1]:443");
        bytes = &bytes[len..];
        let padding = VarInt::decode(&mut bytes).unwrap().into_inner();
        assert!((64..=512).contains(&padding));
        assert_eq!(padding as usize, bytes.len());
    }

    #[tokio::test]
    async fn tcp_response_preserves_following_payload_and_reports_rejection() {
        let mut bytes: &[u8] = b"\0\0\x03abcdata";
        tcp_response(&mut bytes).await.unwrap();
        assert_eq!(bytes, b"data");
        let mut refused: &[u8] = b"\x01\x04nope\0";
        let error = tcp_response(&mut refused).await.unwrap_err();
        assert_eq!(error.kind, FlowErrorKind::Refused);
        assert!(error.is_destination_reply());
        let mut truncated: &[u8] = b"\0\0\x03ab";
        assert_eq!(
            tcp_response(&mut truncated).await.unwrap_err().kind,
            FlowErrorKind::Protocol
        );
    }
}
