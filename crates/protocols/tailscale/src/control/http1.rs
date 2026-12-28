//! Just enough HTTP/1.1 for the control protocol: fetching the server key
//! and the upgrade to ts2021.
use std::io;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

const MAX_HEAD: usize = 16 << 10;
const MAX_BODY: usize = 1 << 20;

/// A response head and the bytes read past it.
#[derive(Debug)]
pub(crate) struct Response {
    pub(crate) status: u16,
    pub(crate) headers: Vec<(String, String)>,
    /// Bytes that followed the head: the start of the body, or of the
    /// upgraded protocol.
    pub(crate) rest: Vec<u8>,
}

impl Response {
    pub(crate) fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.to_owned())
}

/// Writes a request without a body.
pub(crate) async fn send_request<S: AsyncWrite + Unpin>(
    io: &mut S,
    method: &str,
    host: &str,
    path: &str,
    headers: &[(&str, &str)],
) -> io::Result<()> {
    let mut request = format!("{method} {path} HTTP/1.1\r\nHost: {host}\r\n");
    for (name, value) in headers {
        request.push_str(&format!("{name}: {value}\r\n"));
    }
    request.push_str("\r\n");
    io.write_all(request.as_bytes()).await?;
    io.flush().await
}

/// Reads a response head; bytes after it stay in [`Response::rest`].
pub(crate) async fn read_head<S: AsyncRead + Unpin>(io: &mut S) -> io::Result<Response> {
    let mut buf = Vec::with_capacity(1024);
    loop {
        let mut chunk = [0u8; 1024];
        let n = io.read(&mut chunk).await?;
        if n == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        buf.extend_from_slice(&chunk[..n]);
        let mut headers = [httparse::EMPTY_HEADER; 32];
        let mut response = httparse::Response::new(&mut headers);
        match response.parse(&buf) {
            Ok(httparse::Status::Complete(len)) => {
                let status = response.code.ok_or_else(|| invalid("missing status"))?;
                let headers = response
                    .headers
                    .iter()
                    .map(|h| {
                        (
                            h.name.to_owned(),
                            String::from_utf8_lossy(h.value).into_owned(),
                        )
                    })
                    .collect();
                return Ok(Response {
                    status,
                    headers,
                    rest: buf[len..].to_vec(),
                });
            }
            Ok(httparse::Status::Partial) if buf.len() < MAX_HEAD => {}
            Ok(httparse::Status::Partial) => return Err(invalid("HTTP response head too long")),
            Err(error) => return Err(invalid(&format!("malformed HTTP response: {error}"))),
        }
    }
}

/// Reads the body of a response to a request sent with
/// `Connection: close`: by length, chunked, or up to the end of the stream.
pub(crate) async fn read_body<S: AsyncRead + Unpin>(
    io: &mut S,
    head: &Response,
) -> io::Result<Vec<u8>> {
    let mut body = head.rest.clone();
    let length = head
        .header("content-length")
        .map(|v| v.trim().parse::<usize>())
        .transpose()
        .map_err(|_| invalid("bad Content-Length"))?;
    let mut chunk = [0u8; 4096];
    while length.is_none_or(|len| body.len() < len) {
        let n = io.read(&mut chunk).await?;
        if n == 0 {
            if length.is_some() {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            break;
        }
        body.extend_from_slice(&chunk[..n]);
        if body.len() > MAX_BODY {
            return Err(invalid("HTTP response body too long"));
        }
    }
    if let Some(len) = length {
        body.truncate(len);
    } else if head
        .header("transfer-encoding")
        .is_some_and(|v| v.eq_ignore_ascii_case("chunked"))
    {
        body = dechunk(&body)?;
    }
    Ok(body)
}

fn dechunk(mut data: &[u8]) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let line_end = data
            .windows(2)
            .position(|w| w == b"\r\n")
            .ok_or_else(|| invalid("truncated chunk"))?;
        let size_text = std::str::from_utf8(&data[..line_end]).map_err(|_| invalid("bad chunk"))?;
        let size_text = size_text.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size_text, 16).map_err(|_| invalid("bad chunk size"))?;
        data = &data[line_end + 2..];
        if size == 0 {
            return Ok(out);
        }
        let chunk = data.get(..size).ok_or_else(|| invalid("truncated chunk"))?;
        out.extend_from_slice(chunk);
        data = data
            .get(size + 2..)
            .ok_or_else(|| invalid("truncated chunk"))?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn parses_heads_and_bodies() {
        let mut wire: &[u8] =
            b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nX-A: b\r\n\r\nhello trailing";
        let head = read_head(&mut wire).await.unwrap();
        assert_eq!((head.status, head.header("x-a")), (200, Some("b")));
        assert_eq!(read_body(&mut wire, &head).await.unwrap(), b"hello");

        let mut wire: &[u8] =
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n2;x=y\r\nde\r\n0\r\n\r\n";
        let head = read_head(&mut wire).await.unwrap();
        assert_eq!(read_body(&mut wire, &head).await.unwrap(), b"abcde");

        let mut wire: &[u8] = b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: x\r\n\r\n\x02\x00";
        let head = read_head(&mut wire).await.unwrap();
        assert_eq!((head.status, head.rest.as_slice()), (101, &b"\x02\x00"[..]));

        let mut wire: &[u8] = b"HTTP/1.1 200 OK\r\n";
        assert!(read_head(&mut wire).await.is_err());
        let mut wire: &[u8] = b"garbage\r\n\r\n";
        assert!(read_head(&mut wire).await.is_err());
    }
}
