//! The `tls` field of outbounds that connect over TLS.
//!
//! ```json
//! {
//!   "enabled": true,
//!   "server_name": "proxy.example.com",
//!   "certificate": "-----BEGIN CERTIFICATE-----\n...",
//!   "certificate_path": "ca.pem"
//! }
//! ```
//!
//! `server_name` defaults to the server's host. `certificate` (a PEM string
//! or an array of PEM lines) and `certificate_path` add trusted CAs on top
//! of the Chrome root store. `insecure` turns certificate verification off.
//! ALPN is not configurable: the transport decides it.
//!
//! A relative `certificate_path` is resolved against the configuration
//! file's directory when the outbound is built ([`Tls::certificates`]).
//! Validation never reads it: the protocol's factory reports it through
//! `SettingsFactory::files` ([`Tls::file`]) and checks its content with
//! [`valid_pem`], so the engine reports a missing or invalid file at this
//! field before building and rebuilds the outbound when the file changes.
use super::{error, raw};
use base64ct::{Base64UrlUnpadded, Encoding};
use rivulet_core::{
    addr::DomainName,
    component::{BuildError, FileRef, SettingsError},
};
use rivulet_tls::{ChromeProfile, ClientConfig, RealityConfig, ServerName};
use serde::Deserialize;
use std::{
    fmt, fs,
    net::IpAddr,
    path::{Path, PathBuf},
};

/// Whether a protocol can run without TLS.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Requirement {
    /// TLS is always on; `enabled` may only be `true` and may be left out.
    /// The protocol's display name goes into the error message.
    Always(&'static str),
    /// Like `Always`, without `insecure`.
    AlwaysVerified(&'static str),
    /// TLS is on only with `"enabled": true` (sing-box's rule).
    Optional,
    /// Like `Optional`, with VLESS support for REALITY.
    OptionalReality,
}

/// Validated TLS settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tls {
    /// TLS server name as configured; see [`Tls::server_name`].
    pub server_name: Option<String>,
    /// Extra trusted CA certificates given inline (`certificate`), in PEM.
    pub certificate_pem: Option<Vec<u8>>,
    /// File with more trusted CA certificates in PEM (`certificate_path`)
    /// as configured; see [`Tls::certificates`].
    pub certificate_path: Option<PathBuf>,
    /// Whether any certificate is taken (`insecure`).
    pub insecure: bool,
    /// The configured REALITY authentication settings, when enabled.
    pub reality: Option<Box<Reality>>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Pem {
    One(String),
    Lines(Vec<String>),
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct Raw {
    enabled: Option<bool>,
    server_name: Option<String>,
    certificate: Option<Pem>,
    certificate_path: Option<String>,
}

/// The validated credentials for REALITY.
#[derive(Clone, PartialEq, Eq)]
pub struct Reality {
    public_key: [u8; 32],
    short_id: [u8; 8],
    mldsa65_verify: Option<Vec<u8>>,
}

impl fmt::Debug for Reality {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Reality").finish_non_exhaustive()
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawReality {
    enabled: Option<bool>,
    public_key: Option<String>,
    short_id: Option<String>,
    mldsa65_verify: Option<String>,
}

fn reality_key(
    text: Option<&str>,
    len: usize,
    path: &str,
    errors: &mut Vec<SettingsError>,
) -> Option<Vec<u8>> {
    if let Some(bytes) = text
        .filter(|s| s.len() == (len * 4).div_ceil(3))
        .and_then(|s| Base64UrlUnpadded::decode_vec(s).ok())
        && bytes.len() == len
    {
        return Some(bytes);
    }
    errors.push(error(
        path,
        format!("expected {len} bytes encoded as unpadded base64url"),
    ));
    None
}

impl Reality {
    fn parse(
        value: &serde_json::Value,
        path: &str,
        errors: &mut Vec<SettingsError>,
    ) -> Option<Self> {
        let settings: RawReality = raw(value, path, errors)?;
        if settings.enabled != Some(true) {
            return None;
        }
        let before = errors.len();
        let public_key = reality_key(
            settings.public_key.as_deref(),
            32,
            &format!("{path}/public_key"),
            errors,
        );
        let text = settings.short_id.as_deref().unwrap_or_default();
        let mut short_id = [0; 8];
        if text.len() > 16
            || !text.len().is_multiple_of(2)
            || hex::decode_to_slice(text, &mut short_id[..text.len() / 2]).is_err()
        {
            errors.push(error(
                &format!("{path}/short_id"),
                "expected an even number of hexadecimal characters, at most 16",
            ));
        }
        let mldsa65_verify = settings
            .mldsa65_verify
            .as_deref()
            .filter(|s| !s.is_empty())
            .and_then(|s| {
                reality_key(
                    Some(s),
                    RealityConfig::MLDSA_PUBLIC_KEY_LEN,
                    &format!("{path}/mldsa65_verify"),
                    errors,
                )
            });
        if errors.len() != before {
            return None;
        }
        Some(Self {
            public_key: public_key?.try_into().ok()?,
            short_id,
            mldsa65_verify,
        })
    }
}

/// Whether `pem` holds certificates usable as trusted CAs.
pub fn valid_pem(pem: &[u8]) -> bool {
    rivulet_tls::RootStore::from_pem(pem).is_ok()
}

impl Tls {
    /// Parses the field's value (`None` when the field is absent) at JSON
    /// Pointer `path`. Returns `None` when TLS is off or the value is
    /// invalid; problems go to `errors`.
    pub fn parse(
        value: Option<&serde_json::Value>,
        path: &str,
        requirement: Requirement,
        errors: &mut Vec<SettingsError>,
    ) -> Option<Self> {
        let reality_value = value.and_then(|value| value.get("reality"));
        if requirement != Requirement::OptionalReality && reality_value.is_some() {
            errors.push(error(
                &format!("{path}/reality"),
                "unknown field `reality`: only VLESS supports REALITY",
            ));
            return None;
        }
        // What only some protocols have is taken out first, so the others
        // refuse it as a field they do not know.
        let mut insecure = false;
        let raw: Raw = match value {
            Some(value) => {
                let mut ordinary = value.clone();
                if let Some(fields) = ordinary.as_object_mut() {
                    fields.remove("reality");
                    if !matches!(requirement, Requirement::AlwaysVerified(_))
                        && let Some(value) = fields.remove("insecure")
                    {
                        let Some(value) = value.as_bool() else {
                            errors.push(error(&format!("{path}/insecure"), "expected a boolean"));
                            return None;
                        };
                        insecure = value;
                    }
                }
                raw(&ordinary, path, errors)?
            }
            None => Raw::default(),
        };
        let start = errors.len();
        let reality = reality_value
            .and_then(|value| Reality::parse(value, &format!("{path}/reality"), errors))
            .map(Box::new);
        match (requirement, raw.enabled) {
            (Requirement::Always(name) | Requirement::AlwaysVerified(name), Some(false)) => {
                errors.push(error(
                    &format!("{path}/enabled"),
                    format!("{name} always uses TLS: leave `enabled` out or set it to true"),
                ));
            }
            (Requirement::Optional | Requirement::OptionalReality, None | Some(false)) => {
                if reality.is_some() {
                    errors.push(error(
                        &format!("{path}/enabled"),
                        "REALITY requires TLS to be enabled",
                    ));
                }
                return None;
            }
            _ => {}
        }
        if reality.is_some()
            && raw
                .server_name
                .as_deref()
                .is_none_or(|name| name.parse::<IpAddr>().is_ok() || DomainName::new(name).is_err())
        {
            errors.push(error(
                &format!("{path}/server_name"),
                "REALITY requires a DNS server name",
            ));
        } else if let Some(name) = &raw.server_name
            && name.parse::<IpAddr>().is_err()
            && DomainName::new(name).is_err()
        {
            errors.push(error(
                &format!("{path}/server_name"),
                "invalid ASCII host name",
            ));
        }
        if insecure && reality.is_some() {
            errors.push(error(
                &format!("{path}/insecure"),
                "REALITY authenticates the server itself: leave `insecure` out",
            ));
        }
        let pem = match raw.certificate {
            None => None,
            Some(Pem::One(s)) => Some(s.into_bytes()),
            Some(Pem::Lines(lines)) => Some(lines.join("\n").into_bytes()),
        };
        if let Some(pem) = &pem
            && !valid_pem(pem)
        {
            errors.push(error(
                &format!("{path}/certificate"),
                "invalid PEM certificate",
            ));
        }
        // The file is read and checked by the engine (see the module
        // documentation), so validation stays free of side effects.
        let certificate_path = raw.certificate_path.map(PathBuf::from);
        if certificate_path
            .as_ref()
            .is_some_and(|p| p.as_os_str().is_empty())
        {
            errors.push(error(&format!("{path}/certificate_path"), "empty path"));
        }
        (errors.len() == start).then_some(Self {
            server_name: raw.server_name,
            certificate_pem: pem,
            certificate_path,
            insecure,
            reality,
        })
    }

    /// The name verified against the certificate and sent as SNI: the
    /// configured `server_name`, otherwise `host` (the server address
    /// without brackets).
    pub fn server_name(&self, host: &str) -> ServerName {
        let name = self.server_name.as_deref().unwrap_or(host);
        match name.parse::<IpAddr>() {
            Ok(ip) => ServerName::Ip(ip),
            Err(_) => ServerName::Dns(name.to_owned()),
        }
    }

    /// Every extra trusted CA certificate in PEM: the inline ones, then the
    /// file's, with a relative `certificate_path` resolved against
    /// `base_dir` (the process working directory when `None`). `None` when
    /// neither is configured. `field` names the setting in the error
    /// message, for example `tls.certificate_path`.
    pub fn certificates(
        &self,
        base_dir: Option<&Path>,
        field: &str,
    ) -> Result<Option<Vec<u8>>, String> {
        let mut pem = self.certificate_pem.clone();
        if let Some(path) = &self.certificate_path {
            let path = match base_dir {
                Some(base) if path.is_relative() => base.join(path),
                _ => path.clone(),
            };
            let bytes = fs::read(&path)
                .map_err(|e| format!("{field}: cannot read {}: {e}", path.display()))?;
            if !valid_pem(&bytes) {
                return Err(format!(
                    "{field}: {}: invalid PEM certificate",
                    path.display()
                ));
            }
            let all = pem.get_or_insert_with(Vec::new);
            if !all.is_empty() {
                all.push(b'\n');
            }
            all.extend(bytes);
        }
        Ok(pem)
    }

    /// The configured `certificate_path` for `SettingsFactory::files`,
    /// reported at `{path}/certificate_path`.
    pub fn file(&self, path: &str) -> Option<FileRef> {
        self.certificate_path.clone().map(|file| FileRef {
            file,
            path: format!("{path}/certificate_path"),
        })
    }

    /// A client configuration with the Chrome profile, the extra CAs from
    /// [`Tls::certificates`] and the ALPN list the transport needs.
    pub fn client_config(
        &self,
        extra_ca: Option<&[u8]>,
        alpn: &[&[u8]],
    ) -> Result<ClientConfig, rivulet_tls::Error> {
        let mut builder = ClientConfig::builder(ChromeProfile::v154()).alpn(alpn);
        if let Some(pem) = extra_ca {
            builder = builder.add_ca_pem(pem)?;
        }
        if let Some(reality) = &self.reality {
            builder = builder.reality(RealityConfig::new(
                reality.public_key,
                reality.short_id,
                reality.mldsa65_verify.as_deref(),
            )?);
        }
        if self.insecure {
            builder = builder.danger_accept_invalid_certs();
        }
        builder.build()
    }

    /// The same over QUIC, reading the CA file itself. Its ALPN is `h3`
    /// unless the caller changes it.
    pub fn quic_config(
        &self,
        base_dir: Option<&Path>,
    ) -> Result<rivulet_tls::quic::ClientBuilder, BuildError> {
        let mut builder = rivulet_tls::quic::ClientConfig::builder(ChromeProfile::v154());
        if let Some(pem) = self.certificates(base_dir, "tls.certificate_path")? {
            builder = builder.add_ca_pem(&pem)?;
        }
        if self.insecure {
            builder = builder.danger_accept_invalid_certs();
        }
        Ok(builder)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn parse(
        value: serde_json::Value,
        requirement: Requirement,
    ) -> Result<Option<Tls>, Vec<String>> {
        let mut errors = Vec::new();
        let tls = Tls::parse(Some(&value), "/tls", requirement, &mut errors);
        if errors.is_empty() {
            Ok(tls)
        } else {
            Err(errors.into_iter().map(|e| e.path).collect())
        }
    }

    #[test]
    fn only_vless_can_enable_reality() {
        let mut value = json!({
            "enabled": true, "server_name": "target.example.com",
            "reality": { "enabled": true, "public_key": "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA", "short_id": "1234" }
        });
        let tls = parse(value.clone(), Requirement::OptionalReality)
            .unwrap()
            .unwrap();
        assert_eq!(
            tls.reality.unwrap().short_id,
            [0x12, 0x34, 0, 0, 0, 0, 0, 0]
        );
        assert_eq!(
            parse(value.clone(), Requirement::Optional),
            Err(vec!["/tls/reality".into()])
        );
        value["enabled"] = json!(false);
        assert_eq!(
            parse(value.clone(), Requirement::OptionalReality),
            Err(vec!["/tls/enabled".into()])
        );
        value["enabled"] = json!(true);
        value["server_name"] = json!("127.0.0.1");
        assert_eq!(
            parse(value, Requirement::OptionalReality),
            Err(vec!["/tls/server_name".into()])
        );
    }

    #[test]
    fn rejects_malformed_reality_keys_and_short_ids() {
        let value = json!({
            "enabled": true,
            "server_name": "target.example.com",
            "reality": { "enabled": true, "public_key": "abc=", "short_id": "abc", "mldsa65_verify": "AA" }
        });
        assert_eq!(
            parse(value, Requirement::OptionalReality),
            Err(vec![
                "/tls/reality/public_key".into(),
                "/tls/reality/short_id".into(),
                "/tls/reality/mldsa65_verify".into()
            ]),
        );
    }

    #[test]
    fn requirement_decides_when_tls_is_on() {
        let always = Requirement::Always("Naive");
        let mut errors = Vec::new();
        assert!(Tls::parse(None, "/tls", always, &mut errors).is_some());
        assert!(Tls::parse(None, "/tls", Requirement::Optional, &mut errors).is_none());
        assert!(errors.is_empty());
        assert!(parse(json!({}), always).unwrap().is_some());
        assert!(parse(json!({}), Requirement::Optional).unwrap().is_none());
        assert!(
            parse(json!({"enabled": false}), Requirement::Optional)
                .unwrap()
                .is_none()
        );
        assert!(
            parse(json!({"enabled": true}), Requirement::Optional)
                .unwrap()
                .is_some()
        );
        assert_eq!(
            parse(json!({"enabled": false}), always).unwrap_err(),
            ["/tls/enabled"]
        );
    }

    #[test]
    fn fields_and_errors() {
        let tls = parse(
            json!({"enabled": true, "server_name": "cdn.example.com", "certificate_path": "ca.pem"}),
            Requirement::Optional,
        )
        .unwrap()
        .unwrap();
        assert!(matches!(
            tls.server_name("192.0.2.1"),
            ServerName::Dns(name) if name == "cdn.example.com"
        ));
        assert_eq!(tls.file("/tls").unwrap().path, "/tls/certificate_path");
        let plain = parse(json!({"enabled": true}), Requirement::Optional)
            .unwrap()
            .unwrap();
        assert!(matches!(
            plain.server_name("192.0.2.1"),
            ServerName::Ip(ip) if ip.to_string() == "192.0.2.1"
        ));
        assert_eq!(
            parse(
                json!({"enabled": true, "server_name": "bad host", "certificate": "nope", "certificate_path": ""}),
                Requirement::Optional
            )
            .unwrap_err(),
            ["/tls/server_name", "/tls/certificate", "/tls/certificate_path"]
        );
        assert_eq!(
            parse(json!({"alpn": ["h2"]}), Requirement::Optional).unwrap_err(),
            ["/tls"]
        );
    }
}
