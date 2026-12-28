//! `Proxy-Authorization: Basic` credentials (RFC 7617).

/// Decodes the credentials of a `Basic` authorization value, returning the
/// `username:password` bytes.
pub(crate) fn credentials(value: &[u8]) -> Option<Vec<u8>> {
    let value = value.trim_ascii();
    let space = value.iter().position(|&b| b == b' ')?;
    let (scheme, token) = value.split_at(space);
    if !scheme.eq_ignore_ascii_case(b"basic") {
        return None;
    }
    decode_base64(token.trim_ascii())
}

/// The `Basic` authorization value for `username` and `password`.
pub(crate) fn authorization(username: &str, password: &str) -> String {
    format!(
        "Basic {}",
        encode_base64(format!("{username}:{password}").as_bytes())
    )
}

/// Standard base64 with padding.
fn encode_base64(input: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = u32::from(b[0]) << 16 | u32::from(b[1]) << 8 | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(char::from(ALPHABET[(n >> (18 - 6 * i) & 63) as usize]));
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// Standard base64 with optional padding.
fn decode_base64(input: &[u8]) -> Option<Vec<u8>> {
    let input = input
        .strip_suffix(b"==")
        .or_else(|| input.strip_suffix(b"="))
        .unwrap_or(input);
    if input.len() % 4 == 1 {
        return None;
    }
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let mut acc = 0u32;
    let mut bits = 0;
    for &c in input {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        acc = acc << 6 | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes() {
        assert_eq!(
            credentials(b"Basic YWxpY2U6c2VjcmV0").as_deref(),
            Some(&b"alice:secret"[..])
        );
        assert_eq!(credentials(b"basic  YTpi ").as_deref(), Some(&b"a:b"[..]));
        assert_eq!(credentials(b"Basic YQ==").as_deref(), Some(&b"a"[..]));
        assert_eq!(credentials(b"Basic YWI=").as_deref(), Some(&b"ab"[..]));
        assert_eq!(credentials(b"Bearer YTpi"), None);
        assert_eq!(credentials(b"Basic Y"), None);
        assert_eq!(credentials(b"Basic YT!i"), None);
        assert_eq!(credentials(b"Basic"), None);
    }

    #[test]
    fn encodes() {
        assert_eq!(authorization("alice", "secret"), "Basic YWxpY2U6c2VjcmV0");
        assert_eq!(authorization("a", ""), "Basic YTo=");
        assert_eq!(authorization("ab", "c"), "Basic YWI6Yw==");
        for len in 1..10 {
            let input: Vec<u8> = (0..len).map(|i: u8| i.wrapping_mul(37)).collect();
            let value = format!("Basic {}", encode_base64(&input));
            assert_eq!(credentials(value.as_bytes()), Some(input));
        }
    }
}
