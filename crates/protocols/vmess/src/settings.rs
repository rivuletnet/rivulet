use rivulet_core::component::SettingsError;
use rivulet_transport::{
    carrier::{self, Server},
    settings::{Multiplex, Tls, Transport, tls::Requirement},
};
use serde::Deserialize;
use serde_json::Value;
use uuid::Uuid;
use zeroize::Zeroizing;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Security {
    Aes,
    ChaCha,
    Plain,
    Raw,
}

#[derive(Clone, Copy)]
pub(crate) struct Options {
    pub security: Security,
    pub padding: bool,
}

pub(crate) struct Settings {
    pub server: Server,
    pub uuid: Zeroizing<[u8; 16]>,
    pub options: Options,
    pub xudp: bool,
    pub tls: Option<Tls>,
    pub transport: Option<Transport>,
    pub multiplex: Option<Multiplex>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    server: String,
    server_port: u16,
    uuid: String,
    security: Option<String>,
    #[serde(default)]
    alter_id: u32,
    #[serde(default)]
    global_padding: bool,
    #[serde(default)]
    authenticated_length: bool,
    packet_encoding: Option<String>,
    tls: Option<Value>,
    transport: Option<Value>,
    multiplex: Option<Value>,
}

fn error(path: &str, message: impl Into<String>) -> SettingsError {
    SettingsError {
        path: path.into(),
        message: message.into(),
    }
}

impl Settings {
    pub fn parse(json: &Value) -> Result<Self, Vec<SettingsError>> {
        let raw = Raw::deserialize(json).map_err(|e| vec![error("", e.to_string())])?;
        let mut errors = vec![];
        let server = Server::parse(&raw.server, raw.server_port)
            .map_err(|e| errors.push(error("/server", e)))
            .ok();
        if raw.server_port == 0 {
            errors.push(error("/server_port", "must be nonzero"));
        }
        let uuid = Uuid::try_parse(&raw.uuid)
            .map_err(|_| errors.push(error("/uuid", "invalid UUID")))
            .ok();
        if raw.alter_id != 0 {
            errors.push(error("/alter_id", "VMess AEAD requires alter_id 0"));
        }
        if raw.authenticated_length {
            errors.push(error(
                "/authenticated_length",
                "experimental VMess length authentication is not supported",
            ));
        }
        let security = match raw.security.as_deref() {
            None | Some("auto" | "aes-128-gcm") => Security::Aes,
            Some("chacha20-poly1305") => Security::ChaCha,
            Some("none") => Security::Plain,
            Some("zero") => Security::Raw,
            _ => {
                errors.push(error("/security", "unsupported VMess payload cipher"));
                Security::Aes
            }
        };
        if raw.global_padding && matches!(security, Security::Plain | Security::Raw) {
            errors.push(error(
                "/global_padding",
                "global padding requires an AEAD payload cipher",
            ));
        }
        let xudp = match raw.packet_encoding.as_deref() {
            None | Some("") => false,
            Some("xudp") => true,
            _ => {
                errors.push(error("/packet_encoding", "use xudp or an empty string"));
                false
            }
        };
        let tls = Tls::parse(raw.tls.as_ref(), "/tls", Requirement::Optional, &mut errors);
        let transport = raw
            .transport
            .as_ref()
            .and_then(|t| carrier::parse_transport(t, tls.as_ref(), "/transport", &mut errors));
        let multiplex = raw
            .multiplex
            .as_ref()
            .and_then(|m| Multiplex::parse(m, "/multiplex", &mut errors));
        if !errors.is_empty() {
            return Err(errors);
        }
        Ok(Self {
            server: server.expect("validated server"),
            uuid: Zeroizing::new(uuid.expect("validated UUID").into_bytes()),
            options: Options {
                security,
                padding: raw.global_padding,
            },
            xudp,
            tls,
            transport,
            multiplex,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn no_legacy_or_implicit_downgrade() {
        let base = json!({
            "server": "proxy.test", "server_port": 443,
            "uuid": "00000000-0000-4000-8000-000000000001",
        });
        assert_eq!(
            Settings::parse(&base).unwrap().options.security,
            Security::Aes
        );
        for (key, value) in [
            ("alter_id", json!(1)),
            ("uuid", json!("not-a-uuid")),
            ("security", json!("aes-128-cfb")),
            ("packet_encoding", json!("packetaddr")),
            ("authenticated_length", json!(true)),
        ] {
            let mut v = base.clone();
            v[key] = value;
            let Err(errors) = Settings::parse(&v) else {
                panic!("accepted {key}")
            };
            assert_eq!(errors[0].path, format!("/{key}"));
        }
    }
}
