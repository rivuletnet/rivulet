//! The `udp_over_tcp` field: sing-box's UDP over TCP for Shadowsocks, SOCKS
//! and Naive outbounds (off by default, version 2).
//!
//! `true`, or `{ "enabled": true, "version": 2 }`.
use super::{error, raw};
use rivulet_core::component::SettingsError;
use serde::Deserialize;

/// A validated, enabled `udp_over_tcp`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UdpOverTcp {
    /// Protocol version, 1 or 2.
    pub version: u8,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Object {
    enabled: Option<bool>,
    version: Option<u8>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Raw {
    Flag(bool),
    Object(Object),
}

impl UdpOverTcp {
    /// Parses the field's value at JSON Pointer `path`. Returns `None` when
    /// it is off or invalid.
    pub fn parse(
        value: &serde_json::Value,
        path: &str,
        errors: &mut Vec<SettingsError>,
    ) -> Option<Self> {
        // An untagged enum hides the object's own errors, so parse it
        // directly when it is one.
        let raw = if value.is_object() {
            Raw::Object(raw(value, path, errors)?)
        } else {
            raw(value, path, errors)?
        };
        match raw {
            Raw::Flag(false) => None,
            Raw::Flag(true) => Some(Self { version: 2 }),
            Raw::Object(o) => {
                let version = o.version.unwrap_or(2);
                if !matches!(version, 1 | 2) {
                    errors.push(error(&format!("{path}/version"), "must be 1 or 2"));
                    return None;
                }
                (o.enabled == Some(true)).then_some(Self { version })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn parse(value: serde_json::Value) -> Result<Option<UdpOverTcp>, Vec<String>> {
        let mut errors = Vec::new();
        let u = UdpOverTcp::parse(&value, "/udp_over_tcp", &mut errors);
        if errors.is_empty() {
            Ok(u)
        } else {
            Err(errors.into_iter().map(|e| e.path).collect())
        }
    }

    #[test]
    fn forms() {
        assert_eq!(parse(json!(false)).unwrap(), None);
        assert_eq!(parse(json!(true)).unwrap(), Some(UdpOverTcp { version: 2 }));
        assert_eq!(parse(json!({"enabled": false})).unwrap(), None);
        assert_eq!(
            parse(json!({"enabled": true, "version": 1})).unwrap(),
            Some(UdpOverTcp { version: 1 })
        );
        assert_eq!(
            parse(json!({"enabled": true, "version": 3})).unwrap_err(),
            ["/udp_over_tcp/version"]
        );
        assert_eq!(
            parse(json!({"enabled": true, "extra": 1})).unwrap_err(),
            ["/udp_over_tcp"]
        );
        assert_eq!(parse(json!(2)).unwrap_err(), ["/udp_over_tcp"]);
    }
}
