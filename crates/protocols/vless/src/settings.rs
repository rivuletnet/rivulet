use crate::encryption::Config;
use rivulet_core::component::SettingsError;
use rivulet_transport::{
    carrier::{self, Server},
    settings::{Multiplex, Tls, Transport, tls::Requirement},
};
use serde::Deserialize;
use serde_json::Value;
use std::sync::Arc;
use uuid::Uuid;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PacketEncoding {
    Xudp,
    LengthPrefixed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Flow {
    Vision,
    VisionUdp443,
}

impl Flow {
    pub(crate) fn allows_udp(self, port: u16) -> bool {
        port != 443 || self == Self::VisionUdp443
    }
}

pub(crate) struct Settings {
    pub(crate) server: Server,
    pub(crate) uuid: [u8; 16],
    pub(crate) tls: Option<Tls>,
    pub(crate) transport: Option<Transport>,
    pub(crate) multiplex: Option<Multiplex>,
    pub(crate) packet_encoding: PacketEncoding,
    pub(crate) flow: Option<Flow>,
    pub(crate) encryption: Option<Arc<Config>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    server: String,
    server_port: u16,
    uuid: String,
    flow: Option<String>,
    #[serde(default = "no_encryption")]
    encryption: String,
    tls: Option<Value>,
    transport: Option<Value>,
    multiplex: Option<Value>,
    packet_encoding: Option<String>,
}

fn no_encryption() -> String {
    "none".into()
}

fn error(path: &str, message: impl Into<String>) -> SettingsError {
    SettingsError {
        path: path.into(),
        message: message.into(),
    }
}

impl Settings {
    pub(crate) fn from_json(value: &Value) -> Result<Self, Vec<SettingsError>> {
        let raw = Raw::deserialize(value).map_err(|e| vec![error("", e.to_string())])?;
        let mut errors = Vec::new();
        if raw.server_port == 0 {
            errors.push(error("/server_port", "must be nonzero"));
        }
        let server = Server::parse(&raw.server, raw.server_port)
            .map_err(|e| errors.push(error("/server", e)))
            .ok();
        let uuid = Uuid::try_parse(&raw.uuid)
            .map_err(|_| errors.push(error("/uuid", "invalid UUID")))
            .ok();
        let flow = match raw.flow.as_deref() {
            None | Some("") => None,
            Some("xtls-rprx-vision") => Some(Flow::Vision),
            Some("xtls-rprx-vision-udp443") => Some(Flow::VisionUdp443),
            Some(_) => {
                errors.push(error("/flow", "unsupported VLESS flow"));
                None
            }
        };
        let encryption = match Config::parse(&raw.encryption) {
            Ok(option) => option,
            Err(message) => {
                errors.push(error("/encryption", message));
                None
            }
        };
        let packet_encoding = match raw.packet_encoding.as_deref() {
            None | Some("xudp") => PacketEncoding::Xudp,
            Some("") => PacketEncoding::LengthPrefixed,
            Some(_) => {
                errors.push(error(
                    "/packet_encoding",
                    "unsupported packet encoding; use `xudp` or an empty string",
                ));
                PacketEncoding::Xudp
            }
        };
        let tls = Tls::parse(
            raw.tls.as_ref(),
            "/tls",
            Requirement::OptionalReality,
            &mut errors,
        );
        if flow.is_some() {
            if encryption.is_some() {
                errors.push(error(
                    "/encryption",
                    "VLESS Encryption with Vision is not supported",
                ));
            }
            if tls.is_none() {
                errors.push(error("/tls", "Vision requires TLS 1.3 or REALITY"));
            }
            if raw.transport.is_some() {
                errors.push(error(
                    "/transport",
                    "Vision cannot be combined with a transport",
                ));
            }
            if raw.multiplex.is_some() {
                errors.push(error(
                    "/multiplex",
                    "Vision cannot be combined with multiplexing",
                ));
            }
            if packet_encoding != PacketEncoding::Xudp {
                errors.push(error("/packet_encoding", "Vision requires XUDP"));
            }
        }
        let transport = raw
            .transport
            .as_ref()
            .filter(|_| flow.is_none())
            .and_then(|value| {
                carrier::parse_transport(value, tls.as_ref(), "/transport", &mut errors)
            });
        let multiplex = raw
            .multiplex
            .as_ref()
            .filter(|_| flow.is_none())
            .and_then(|value| Multiplex::parse(value, "/multiplex", &mut errors));
        if !errors.is_empty() {
            return Err(errors);
        }
        Ok(Self {
            server: server.expect("validated server"),
            uuid: *uuid.expect("validated UUID").as_bytes(),
            tls,
            transport,
            multiplex,
            packet_encoding,
            flow,
            encryption,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn default_and_explicit_packet_encoding() {
        let mut value = json!({
            "server": "proxy.example.test", "server_port": 443,
            "uuid": "01234567-89ab-cdef-0123-456789abcdef"
        });
        let s = Settings::from_json(&value).unwrap();
        assert_eq!(s.packet_encoding, PacketEncoding::Xudp);
        assert!(s.tls.is_none());
        value["packet_encoding"] = json!("");
        value["flow"] = json!("");
        value["tls"] = json!({"enabled": true});
        value["transport"] = json!({"type": "ws"});
        value["multiplex"] = json!({"enabled": true, "protocol": "yamux"});
        let s = Settings::from_json(&value).unwrap();
        assert_eq!(s.packet_encoding, PacketEncoding::LengthPrefixed);
        assert!(s.tls.is_some() && s.multiplex.is_some());
        assert_eq!(s.transport.unwrap().alpn(), &[b"http/1.1"]);
    }

    #[test]
    fn reality_accepts_grpc_and_xhttp_but_rejects_websocket() {
        let mut value = json!({
            "server": "proxy.example.test", "server_port": 443,
            "uuid": "01234567-89ab-cdef-0123-456789abcdef",
            "tls": {"enabled": true, "server_name": "target.example.test", "reality": {
                "enabled": true, "public_key": "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
            }},
        });
        assert!(
            Settings::from_json(&value)
                .unwrap()
                .tls
                .unwrap()
                .reality
                .is_some()
        );
        for protocol in ["grpc", "xhttp"] {
            value["transport"] = json!({"type": protocol});
            let transport = Settings::from_json(&value).unwrap().transport.unwrap();
            assert!(transport.multiplexed());
        }
        value["transport"] = json!({"type": "ws"});
        let Err(errors) = Settings::from_json(&value) else {
            panic!("REALITY with a WebSocket transport should be rejected");
        };
        assert_eq!(errors[0].path, "/transport");
    }

    #[test]
    fn vision_requires_an_unlayered_tls_carrier_and_xudp() {
        let base = json!({
            "server": "proxy.example.test", "server_port": 443,
            "uuid": "01234567-89ab-cdef-0123-456789abcdef",
            "flow": "xtls-rprx-vision", "tls": {"enabled": true},
        });
        let settings = Settings::from_json(&base).unwrap();
        assert!(!settings.flow.unwrap().allows_udp(443));
        for (field, value) in [
            ("tls", json!({"enabled": false})),
            ("transport", json!({"type": "ws"})),
            ("multiplex", json!({"enabled": false})),
            ("packet_encoding", json!("")),
        ] {
            let mut node = base.clone();
            node[field] = value;
            let Err(errors) = Settings::from_json(&node) else {
                panic!("Vision accepted {field}");
            };
            assert_eq!(errors[0].path, format!("/{field}"));
        }
        let mut encrypted = base.clone();
        encrypted["encryption"] =
            json!("mlkem768x25519plus.native.1rtt.CQAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA");
        let Err(errors) = Settings::from_json(&encrypted) else {
            panic!("Vision accepted VLESS Encryption");
        };
        assert_eq!(errors[0].path, "/encryption");
        encrypted["flow"] = json!("");
        assert!(
            Settings::from_json(&encrypted)
                .unwrap()
                .encryption
                .is_some()
        );
        let mut node = base;
        node["flow"] = json!("xtls-rprx-vision-udp443");
        assert!(
            Settings::from_json(&node)
                .unwrap()
                .flow
                .unwrap()
                .allows_udp(443)
        );
    }

    #[test]
    fn rejects_unsupported_and_invalid_fields() {
        let base = json!({
            "server": "proxy.example.test", "server_port": 443,
            "uuid": "01234567-89ab-cdef-0123-456789abcdef"
        });
        for (field, value, path) in [
            ("server", json!("bad host"), "/server"),
            ("server_port", json!(0), "/server_port"),
            ("uuid", json!("invalid"), "/uuid"),
            ("flow", json!("unknown"), "/flow"),
            ("flow", json!("xtls-rprx-vision"), "/tls"),
            (
                "tls",
                json!({"reality": {"enabled": true}}),
                "/tls/reality/public_key",
            ),
            ("tls", json!({"enabled": true, "alpn": ["h2"]}), "/tls"),
            ("transport", json!({"type": "unknown"}), "/transport"),
            ("encryption", json!(""), "/encryption"),
            (
                "encryption",
                json!("mlkem768x25519plus.native.0rtt.bad-key"),
                "/encryption",
            ),
            (
                "transport",
                json!({"type": "ws", "path": "bad path"}),
                "/transport/path",
            ),
            ("packet_encoding", json!("packetaddr"), "/packet_encoding"),
            (
                "multiplex",
                json!({"enabled": true, "protocol": "unknown"}),
                "/multiplex",
            ),
        ] {
            let mut settings = base.clone();
            settings[field] = value;
            let Err(errors) = Settings::from_json(&settings) else {
                panic!("{field} should be rejected");
            };
            assert_eq!(errors[0].path, path);
        }
    }
}
