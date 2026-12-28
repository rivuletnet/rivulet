//! Validated connection destinations and their wire encoding ([`wire`]).
use std::{net::SocketAddr, sync::Arc};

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
