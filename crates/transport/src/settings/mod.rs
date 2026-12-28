//! Configuration fields shared by the protocols built on this crate, named
//! after sing-box's: `tls`, `transport`, `multiplex` and `udp_over_tcp`.
//!
//! Each is parsed and validated here once; a protocol crate keeps the raw
//! JSON value of the field (`Option<serde_json::Value>` in its own raw
//! settings) and hands it to the parser together with the field's JSON
//! Pointer, so problems are reported at the field like the protocol's own.
//! The configuration schema defines each of them once in `$defs`
//! (the `tls` ones by whether TLS is optional and what the protocol allows;
//! `transport`, `multiplex`, `udp_over_tcp`).
use rivulet_core::component::SettingsError;
use serde::{Deserialize, de::DeserializeOwned};
use std::time::Duration;

pub mod multiplex;
pub mod tls;
pub mod transport;
pub mod udp_over_tcp;

pub use multiplex::{Multiplex, MultiplexProtocol};
pub use tls::Tls;
pub use transport::Transport;
pub use udp_over_tcp::UdpOverTcp;

/// A problem at `path`.
pub(crate) fn error(path: &str, message: impl Into<String>) -> SettingsError {
    SettingsError {
        path: path.into(),
        message: message.into(),
    }
}

/// Deserializes `value` (with `deny_unknown_fields` raw types), reporting a
/// failure at `path`.
pub(crate) fn raw<T: DeserializeOwned>(
    value: &serde_json::Value,
    path: &str,
    errors: &mut Vec<SettingsError>,
) -> Option<T> {
    match T::deserialize(value) {
        Ok(raw) => Some(raw),
        Err(e) => {
            errors.push(error(path, e.to_string()));
            None
        }
    }
}

/// A duration as sing-box writes it: an integer with one of `ms`, `s`,
/// `m`, `h` or `d`, as the schema's duration pattern allows.
pub fn duration(s: &str) -> Option<Duration> {
    let split = s.find(|c: char| !c.is_ascii_digit())?;
    let (digits, unit) = s.split_at(split);
    let n: u64 = digits.parse().ok()?;
    let ms = match unit {
        "ms" => 1,
        "s" => 1_000,
        "m" => 60_000,
        "h" => 3_600_000,
        "d" => 86_400_000,
        _ => return None,
    };
    Some(Duration::from_millis(n.checked_mul(ms)?))
}

/// An optional duration field.
pub(crate) fn optional_duration(
    value: Option<String>,
    path: &str,
    errors: &mut Vec<SettingsError>,
) -> Option<Duration> {
    let text = value?;
    let parsed = duration(&text);
    if parsed.is_none() {
        errors.push(error(
            path,
            format!("invalid duration `{text}` (for example `30s` or `500ms`)"),
        ));
    }
    parsed
}

/// HTTP header values: a string or a list of strings, as sing-box accepts.
#[derive(Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(untagged)]
pub(crate) enum Listable {
    One(String),
    Many(Vec<String>),
}

impl Listable {
    pub(crate) fn into_vec(self) -> Vec<String> {
        match self {
            Self::One(s) => vec![s],
            Self::Many(v) => v,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations() {
        assert_eq!(duration("500ms"), Some(Duration::from_millis(500)));
        assert_eq!(duration("30s"), Some(Duration::from_secs(30)));
        assert_eq!(duration("2m"), Some(Duration::from_secs(120)));
        assert_eq!(duration("1h"), Some(Duration::from_secs(3600)));
        assert_eq!(duration("1d"), Some(Duration::from_secs(86400)));
        for bad in ["", "s", "10", "1.5s", "-1s", "10 s", "3w"] {
            assert_eq!(duration(bad), None, "{bad}");
        }
    }
}
