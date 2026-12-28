//! Regular CONNECT requires exactly :method and :authority (RFC 9114 §4.4).
//! h3 0.0.8 adds :path and :scheme unconditionally to client requests.
//! Reuse its connection driver and use standalone static QPACK for CONNECT.
use super::{Client, SessionState, body, protocol_error};
use h3::proto::varint::VarInt;
use http::{HeaderMap, HeaderName, HeaderValue, Response, StatusCode, uri::Authority};
use qpack::HeaderField;
use rivulet_core::{buf::BufPool, error::FlowError, stream::Duplex};

const LIMIT: u64 = 16 << 10;
const HEADERS: u64 = 1;

fn encode(
    authority: &Authority,
    path: Option<&str>,
    headers: &HeaderMap,
) -> Result<Vec<u8>, FlowError> {
    // Bound allocation before QPACK copies the field values. The encoder
    // checks the decoded size including per-field overhead below.
    let mut bytes = authority
        .as_str()
        .len()
        .saturating_add(path.map_or(0, str::len));
    if bytes > LIMIT as usize {
        return Err(protocol_error("HTTP/3 request field section too large"));
    }
    for (name, value) in headers {
        bytes = bytes
            .saturating_add(name.as_str().len())
            .saturating_add(value.len());
        if bytes > LIMIT as usize {
            return Err(protocol_error("HTTP/3 request field section too large"));
        }
    }
    let pseudo = [
        HeaderField::new(":method", "CONNECT"),
        HeaderField::new(":authority", authority.as_str()),
    ];
    let extended = path.map(|path| {
        [
            HeaderField::new(":protocol", "connect-ip"),
            HeaderField::new(":scheme", "https"),
            HeaderField::new(":path", path),
        ]
    });
    let fields = pseudo
        .into_iter()
        .chain(extended.into_iter().flatten())
        .chain(
            headers
                .iter()
                .map(|(name, value)| HeaderField::from((name.as_str(), value.as_bytes()))),
        );
    let mut block = Vec::new();
    let size = qpack::encode_stateless(&mut block, fields)
        .map_err(|_| protocol_error("invalid HTTP/3 CONNECT request headers"))?;
    if size > LIMIT {
        return Err(protocol_error("HTTP/3 request field section too large"));
    }
    let mut output = Vec::with_capacity(9 + block.len());
    output.push(HEADERS as u8);
    VarInt::from_u64(block.len() as u64)
        .expect("bounded field section")
        .encode(&mut output);
    output.extend_from_slice(&block);
    Ok(output)
}

fn decode(mut block: &[u8]) -> Result<Response<()>, FlowError> {
    // The driver advertised a zero dynamic table. No block may carry a
    // dynamic reference or require a blocked decoder.
    if !block.starts_with(&[0, 0]) {
        return Err(protocol_error("unexpected QPACK dynamic table reference"));
    }
    let fields = qpack::decode_stateless(&mut block, LIMIT)
        .map_err(|_| protocol_error("invalid HTTP/3 response field section"))?
        .fields;
    let mut fields = fields.into_iter();
    let status = fields
        .next()
        .filter(|f| f.name.as_ref() == b":status")
        .ok_or_else(|| protocol_error("missing CONNECT status"))?;
    let status = StatusCode::from_bytes(&status.value).map_err(protocol_error)?;
    if status == StatusCode::SWITCHING_PROTOCOLS {
        return Err(protocol_error("unexpected HTTP/3 upgrade"));
    }
    let mut response = Response::builder()
        .status(status)
        .version(http::Version::HTTP_3)
        .body(())
        .map_err(protocol_error)?;
    for field in fields {
        let name = HeaderName::from_lowercase(&field.name).map_err(protocol_error)?;
        if matches!(
            name.as_str(),
            "connection" | "proxy-connection" | "keep-alive" | "transfer-encoding" | "upgrade"
        ) {
            return Err(protocol_error("connection-specific HTTP/3 header"));
        }
        let value = HeaderValue::from_bytes(&field.value).map_err(protocol_error)?;
        response.headers_mut().append(name, value);
    }
    Ok(response)
}

async fn number(recv: &mut quinn::RecvStream) -> Result<u64, FlowError> {
    let mut buf = [0; 8];
    recv.read_exact(&mut buf[..1])
        .await
        .map_err(protocol_error)?;
    let size = VarInt::encoded_size(buf[0]);
    if size > 1 {
        recv.read_exact(&mut buf[1..size])
            .await
            .map_err(protocol_error)?;
    }
    VarInt::decode(&mut &buf[..size])
        .map(|n| n.into_inner())
        .map_err(|_| protocol_error("bad HTTP/3 integer"))
}

async fn response(recv: &mut quinn::RecvStream) -> Result<Response<()>, FlowError> {
    for _ in 0..32 {
        let kind = number(recv).await?;
        let length = number(recv).await?;
        if length > LIMIT * 2 {
            return Err(protocol_error("HTTP/3 CONNECT frame too large"));
        }
        if kind != HEADERS && !body::extension(kind) {
            return Err(protocol_error(
                "unexpected HTTP/3 frame before CONNECT response",
            ));
        }
        let mut frame = vec![0; length as usize];
        recv.read_exact(&mut frame).await.map_err(protocol_error)?;
        if kind == HEADERS {
            let response = decode(&frame)?;
            if !response.status().is_informational() {
                return Ok(response);
            }
        }
    }
    Err(protocol_error(
        "too many frames before final HTTP/3 response",
    ))
}

impl Client {
    /// Sends an authority-form CONNECT, waits for the final response, and
    /// returns the body as a backpressured byte stream. Check the status
    /// before treating the response body as a tunnel.
    pub async fn connect_tunnel(
        &self,
        authority: &Authority,
        headers: &HeaderMap,
        pool: BufPool,
    ) -> Result<(Response<()>, Duplex), FlowError> {
        let (response, stream, _) = self
            .connect_request(authority, None, headers, pool, false)
            .await?;
        Ok((response, stream))
    }

    pub(crate) async fn connect_request(
        &self,
        authority: &Authority,
        path: Option<&str>,
        headers: &HeaderMap,
        pool: BufPool,
        final_data: bool,
    ) -> Result<(Response<()>, Duplex, u64), FlowError> {
        if *self.state.borrow() != SessionState::Ready {
            return Err(protocol_error("HTTP/3 connection is draining"));
        }
        let request = encode(authority, path, headers)?;
        let (mut send, mut recv) = self
            .connection
            .quinn()
            .open_bi()
            .await
            .map_err(protocol_error)?;
        if *self.state.borrow() != SessionState::Ready {
            return Err(protocol_error("HTTP/3 connection is draining"));
        }
        send.write_all(&request).await.map_err(protocol_error)?;
        let response = response(&mut recv).await?;
        let quarter_stream_id = send.id().index();
        let lower = self.connection.adapt_stream(send, recv, pool.clone());
        Ok((
            response,
            body::duplex(lower, pool, final_data),
            quarter_stream_id,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn regular_connect_uses_only_method_and_authority_pseudo_headers() {
        let authority = "example.org:443".parse().unwrap();
        let mut headers = HeaderMap::new();
        headers.insert("padding", HeaderValue::from_static("XXXX"));
        let request = encode(&authority, None, &headers).unwrap();
        let mut bytes = request.as_slice();
        assert_eq!(VarInt::decode(&mut bytes).unwrap().into_inner(), HEADERS);
        assert_eq!(
            VarInt::decode(&mut bytes).unwrap().into_inner(),
            bytes.len() as u64
        );
        assert_eq!(
            qpack::decode_stateless(&mut bytes, LIMIT).unwrap().fields,
            [
                HeaderField::new(":method", "CONNECT"),
                HeaderField::new(":authority", "example.org:443"),
                HeaderField::new("padding", "XXXX"),
            ]
        );
        headers.insert(
            "padding",
            HeaderValue::from_bytes(&vec![b'X'; LIMIT as usize]).unwrap(),
        );
        assert!(encode(&authority, None, &headers).is_err());
    }

    #[test]
    fn malformed_or_unsupported_response_blocks_are_rejected() {
        let status = HeaderField::new(":status", "200");
        for extra in [
            status.clone(),
            HeaderField::new("connection", "close"),
            HeaderField::new("Padding", "test"),
            HeaderField::new("padding", vec![b'X'; LIMIT as usize]),
        ] {
            let mut block = Vec::new();
            qpack::encode_stateless(&mut block, [status.clone(), extra]).unwrap();
            assert!(decode(&block).is_err());
        }
        for block in [&[1, 0, 0xd9][..], &[0, 0, 0x80], &[0, 0], &[0]] {
            assert!(decode(block).is_err());
        }
    }
}
