//! Validated connection destinations and their wire encoding ([`wire`]).
use std::{
    net::{IpAddr, Ipv6Addr, SocketAddr},
    sync::Arc,
};

pub mod wire;

/// A lowercase ASCII domain name without a trailing root dot.
///
/// Labels follow host-name rules (letters, digits and inner hyphens) and may
/// also contain underscores, which RFC 2181 section 11 permits in DNS names
/// and which service labels such as `_dmarc` or `_443._tcp` use.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct DomainName(Arc<str>);
impl DomainName {
    /// Accepts labels of 1–63 bytes made of ASCII letters, digits, underscores
    /// and hyphens, not starting or ending with a hyphen; the normalized name
    /// fits in 253 bytes.
    pub fn new(name: &str) -> Result<Self, &'static str> {
        let name = name.strip_suffix('.').unwrap_or(name);
        if name.len() > 253
            || name.split('.').any(|label| {
                label.is_empty()
                    || label.len() > 63
                    || label.starts_with('-')
                    || label.ends_with('-')
                    || !label
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            })
        {
            return Err("invalid ASCII domain name");
        }
        Ok(Self(name.to_ascii_lowercase().into()))
    }
    /// Returns the normalized host name.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A destination preserving whether the caller supplied a domain or a numeric address.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub enum Target {
    /// Domain and transport port.
    Domain(DomainName, u16),
    /// Numeric address and transport port, including IPv6 scope when supplied.
    Socket(SocketAddr),
}

impl Target {
    /// Parses a unicast server address. A bare IPv6 literal uses the default
    /// port. Brackets are required to supply a port with an IPv6 address.
    pub fn server_address(text: &str, default: u16) -> Option<Self> {
        let (host, port) = if let Some(rest) = text.strip_prefix('[') {
            let (host, tail) = rest.split_once(']')?;
            host.parse::<Ipv6Addr>().ok()?;
            (
                host,
                if tail.is_empty() {
                    None
                } else {
                    Some(tail.strip_prefix(':')?)
                },
            )
        } else if text.parse::<Ipv6Addr>().is_ok() {
            (text, None)
        } else {
            text.split_once(':')
                .map_or((text, None), |(h, p)| (h, Some(p)))
        };
        let port = match port {
            Some(s) if s.bytes().all(|b| b.is_ascii_digit()) => s.parse().ok()?,
            Some(_) => return None,
            None => default,
        };
        if port == 0 {
            return None;
        }
        if let Ok(ip) = host.parse::<IpAddr>() {
            return unicast_server(ip, port).map(Self::Socket);
        }
        // Do not pass ambiguous numeric addresses to DNS.
        if host.contains('_') || host.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
            return None;
        }
        Some(Self::Domain(DomainName::new(host).ok()?, port))
    }
}

/// Apply the same unicast checks to numeric and DNS-provided server addresses.
pub fn unicast_server(ip: IpAddr, port: u16) -> Option<SocketAddr> {
    let ip = ip.to_canonical();
    if port == 0
        || ip.is_unspecified()
        || ip.is_multicast()
        || matches!(ip, IpAddr::V4(v) if v.is_broadcast())
    {
        return None;
    }
    Some(SocketAddr::new(ip, port))
}
