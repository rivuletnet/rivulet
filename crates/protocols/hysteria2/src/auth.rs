use http::{HeaderMap, HeaderValue, Request, Response};
use rivulet_core::error::{FlowError, FlowErrorKind};
use rivulet_tls::crypto;

const AUTH: &str = "hysteria-auth";
const RATE: &str = "hysteria-cc-rx";
const PADDING: &str = "hysteria-padding";
const UDP: &str = "hysteria-udp";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Negotiated {
    pub(crate) udp: bool,
    pub(crate) receive_rate: Option<u64>,
}

pub(crate) fn request(password: HeaderValue, receive_rate: u64) -> Request<()> {
    let padding = padding();
    Request::post("https://hysteria/auth")
        .header(AUTH, password)
        .header(RATE, receive_rate)
        .header(PADDING, padding)
        .body(())
        .expect("fixed request and validated headers")
}

fn padding() -> HeaderValue {
    let mut padding = vec![0; 256 + (crypto::random_u64() % 257) as usize];
    crypto::random(&mut padding);
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    for byte in &mut padding {
        *byte = ALPHABET[usize::from(*byte & 63)];
    }
    HeaderValue::from_bytes(&padding).expect("ASCII padding")
}

pub(crate) fn response(response: Response<()>) -> Result<Negotiated, FlowError> {
    if response.status().as_u16() != 233 {
        return Err(FlowError::new(
            FlowErrorKind::Auth,
            format!(
                "Hysteria2 authentication failed with HTTP {}",
                response.status().as_u16()
            ),
        ));
    }
    let headers = response.headers();
    Ok(Negotiated {
        udp: field(headers, UDP)?.parse().map_err(|_| invalid(UDP))?,
        receive_rate: match field(headers, RATE)? {
            "auto" => None,
            value => Some(value.parse().map_err(|_| invalid(RATE))?),
        },
    })
}

fn field<'a>(headers: &'a HeaderMap, name: &'static str) -> Result<&'a str, FlowError> {
    let mut values = headers.get_all(name).iter();
    let value = values.next().ok_or_else(|| invalid(name))?;
    if values.next().is_some() {
        return Err(invalid(name));
    }
    value.to_str().map_err(|_| invalid(name))
}

fn invalid(name: &'static str) -> FlowError {
    FlowError::new(
        FlowErrorKind::Protocol,
        format!("invalid or missing Hysteria2 response header {name}"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_has_the_required_pseudo_headers_and_padding() {
        let request = request(HeaderValue::from_static("user:pass"), 125_000);
        assert_eq!(request.method(), "POST");
        assert_eq!(request.uri(), "https://hysteria/auth");
        assert_eq!(request.headers()[AUTH], "user:pass");
        assert_eq!(request.headers()[RATE], "125000");
        assert!((256..=512).contains(&request.headers()[PADDING].len()));
    }

    #[test]
    fn validates_status_udp_and_rate() {
        let reply = |status: u16, rate: &'static str, udp: &'static str| {
            Response::builder()
                .status(status)
                .header(RATE, rate)
                .header(UDP, udp)
                .body(())
                .unwrap()
        };
        assert_eq!(
            response(reply(233, "auto", "false")).unwrap(),
            Negotiated {
                udp: false,
                receive_rate: None,
            }
        );
        assert_eq!(
            response(reply(233, "0", "true")).unwrap().receive_rate,
            Some(0)
        );
        assert_eq!(
            response(reply(404, "auto", "false")).unwrap_err().kind,
            FlowErrorKind::Auth
        );
        assert_eq!(
            response(reply(233, "invalid", "true")).unwrap_err().kind,
            FlowErrorKind::Protocol
        );
        assert_eq!(
            response(reply(233, "0", "invalid")).unwrap_err().kind,
            FlowErrorKind::Protocol
        );
    }
}
