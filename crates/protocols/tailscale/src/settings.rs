//! Settings of the `tailscale` endpoint, field for field like sing-box's
//! where they exist. sing-box fields of features Rivulet does not have are
//! accepted only at their defaults, so a configuration never silently loses a
//! feature (says why each one is missing).
use crate::control::ControlUrl;
use ipnet::IpNet;
use rivulet_core::component::SettingsError;
use serde::Deserialize;
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

/// The control server used when `control_url` is not set.
pub const DEFAULT_CONTROL_URL: &str = "https://controlplane.tailscale.com";
/// The state directory used when `state_directory` is not set, relative to
/// the configuration's directory. Further endpoints get a numbered one (see
/// [`crate::state::directory`]).
pub const DEFAULT_STATE_DIRECTORY: &str = "tailscale";
/// How long a UDP session through the endpoint lives without traffic when
/// `udp_timeout` is not set, as in sing-box.
pub const DEFAULT_UDP_TIMEOUT: Duration = Duration::from_secs(300);

#[derive(Deserialize)]
#[serde(untagged)]
enum Pem {
    One(String),
    Lines(Vec<String>),
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct RawTls {
    certificate: Option<Pem>,
    certificate_path: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    state_directory: Option<String>,
    auth_key: Option<String>,
    control_url: Option<String>,
    #[serde(default)]
    ephemeral: bool,
    hostname: Option<String>,
    #[serde(default)]
    accept_routes: bool,
    #[serde(default)]
    tls: RawTls,
    /// Rivulet's own: look for direct UDP paths.
    direct: Option<bool>,
    wake_relay_probe: Option<bool>,
    exit_node: Option<String>,
    #[serde(default)]
    exit_node_allow_lan_access: bool,
    #[serde(default)]
    advertise_routes: Vec<String>,
    #[serde(default)]
    advertise_exit_node: bool,
    #[serde(default)]
    advertise_tags: Vec<String>,
    udp_timeout: Option<String>,
    // sing-box fields of features Rivulet does not have.
    listen_port: Option<u16>,
    relay_server_port: Option<u16>,
    relay_server_static_endpoints: Option<Vec<String>>,
    system_interface: Option<bool>,
    system_interface_name: Option<String>,
    system_interface_mtu: Option<u32>,
    ssh_server: Option<serde_json::Value>,
    taildrop_directory: Option<String>,
    on_demand: Option<bool>,
}

/// Validated settings of a `tailscale` endpoint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    /// Where the keys are kept, as configured (relative to the
    /// configuration's directory when relative).
    pub state_directory: Option<PathBuf>,
    /// A pre-authorized key for new registrations.
    pub auth_key: Option<String>,
    /// The control server.
    pub control_url: ControlUrl,
    /// Register as an ephemeral node.
    pub ephemeral: bool,
    /// The device name; the system's host name when not set.
    pub hostname: Option<String>,
    /// Route to the subnets peers publish.
    pub accept_routes: bool,
    /// Extra trusted CA certificates given inline, in PEM.
    pub extra_ca_pem: Option<Vec<u8>>,
    /// A file with more trusted CA certificates, as configured.
    pub certificate_path: Option<PathBuf>,
    /// Look for direct UDP paths to peers; off, everything goes through
    /// DERP. On by default.
    pub direct: bool,
    /// Verify a relay-only connection on the first traffic after wake.
    pub wake_relay_probe: bool,
    /// The port of the direct UDP sockets; 0 (the default) for an
    /// ephemeral one.
    pub listen_port: u16,
    /// The peer that carries traffic outside the tailnet: a name or tailnet
    /// address.
    pub exit_node: Option<String>,
    /// With an exit node, destinations in local networks (private and
    /// link-local ranges) do not go to it.
    pub exit_node_allow_lan_access: bool,
    /// Subnets this node routes for the tailnet.
    pub advertise_routes: Vec<IpNet>,
    /// Offer this node as an exit node.
    pub advertise_exit_node: bool,
    /// ACL tags this node asks for.
    pub advertise_tags: Vec<String>,
    /// How long a UDP session lives without traffic.
    pub udp_timeout: Duration,
    /// Where received files go, as configured (relative to the
    /// configuration's directory when relative); without it they wait in
    /// the inbox under the state directory until a client takes them.
    pub taildrop_directory: Option<PathBuf>,
}

impl Settings {
    /// What the node reports in `Hostinfo.RoutableIPs`: the subnets, plus
    /// both default routes for an exit node.
    pub fn routable_ips(&self) -> Vec<IpNet> {
        let mut routes = self.advertise_routes.clone();
        if self.advertise_exit_node {
            routes.push("0.0.0.0/0".parse().expect("valid prefix"));
            routes.push("::/0".parse().expect("valid prefix"));
        }
        routes
    }
}

/// Parses a duration such as `90s`, `5m` or `1h` (also `ms`).
fn duration(s: &str) -> Option<Duration> {
    let split = s.find(|c: char| !c.is_ascii_digit())?;
    let (number, unit) = s.split_at(split);
    let n: u64 = number.parse().ok()?;
    Some(match unit {
        "ms" => Duration::from_millis(n),
        "s" => Duration::from_secs(n),
        "m" => Duration::from_secs(n.checked_mul(60)?),
        "h" => Duration::from_secs(n.checked_mul(3600)?),
        _ => return None,
    })
}

fn error(path: &str, message: impl Into<String>) -> SettingsError {
    SettingsError {
        path: path.into(),
        message: message.into(),
    }
}

/// Whether `pem` holds certificates usable as trusted CAs.
pub(crate) fn valid_pem(pem: &[u8]) -> bool {
    rivulet_tls::RootStore::from_pem(pem).is_ok()
}

impl Settings {
    /// Parses the endpoint's protocol fields (without `type`, `tag` and
    /// `detour`).
    pub fn from_json(value: &serde_json::Value) -> Result<Self, Vec<SettingsError>> {
        let raw = Raw::deserialize(value).map_err(|e| vec![error("", e.to_string())])?;
        let mut errors = Vec::new();
        let unsupported = [
            (
                "relay_server_port",
                raw.relay_server_port.is_some_and(|p| p != 0),
            ),
            (
                "relay_server_static_endpoints",
                raw.relay_server_static_endpoints
                    .as_ref()
                    .is_some_and(|v| !v.is_empty()),
            ),
            ("system_interface", raw.system_interface == Some(true)),
            (
                "system_interface_name",
                raw.system_interface_name
                    .as_ref()
                    .is_some_and(|s| !s.is_empty()),
            ),
            (
                "system_interface_mtu",
                raw.system_interface_mtu.is_some_and(|m| m != 0),
            ),
            (
                "ssh_server",
                raw.ssh_server
                    .as_ref()
                    .is_some_and(|v| v != &serde_json::Value::Bool(false)),
            ),
            ("on_demand", raw.on_demand == Some(true)),
        ];
        for (field, set) in unsupported {
            if set {
                errors.push(error(&format!("/{field}"), "not supported"));
            }
        }
        let exit_node = raw
            .exit_node
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        let mut advertise_routes = Vec::new();
        for (i, text) in raw.advertise_routes.iter().enumerate() {
            match text.parse::<IpNet>() {
                Ok(net) if net.prefix_len() == 0 => errors.push(error(
                    &format!("/advertise_routes/{i}"),
                    "a default route makes an exit node; set advertise_exit_node instead",
                )),
                Ok(net) => advertise_routes.push(net.trunc()),
                Err(_) => errors.push(error(
                    &format!("/advertise_routes/{i}"),
                    "expected a prefix such as 192.168.1.0/24",
                )),
            }
        }
        advertise_routes.sort();
        advertise_routes.dedup();
        for (i, tag) in raw.advertise_tags.iter().enumerate() {
            let name = tag.strip_prefix("tag:").unwrap_or_default();
            if name.is_empty()
                || !name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
            {
                errors.push(error(
                    &format!("/advertise_tags/{i}"),
                    "expected a tag such as tag:server",
                ));
            }
        }
        let udp_timeout = match raw.udp_timeout.as_deref().filter(|s| !s.is_empty()) {
            None => DEFAULT_UDP_TIMEOUT,
            Some(text) => duration(text).filter(|d| !d.is_zero()).unwrap_or_else(|| {
                errors.push(error(
                    "/udp_timeout",
                    "expected a positive duration such as 5m",
                ));
                DEFAULT_UDP_TIMEOUT
            }),
        };
        let state_directory = raw.state_directory.map(PathBuf::from);
        if state_directory
            .as_ref()
            .is_some_and(|d| d.as_os_str().is_empty())
        {
            errors.push(error("/state_directory", "empty path"));
        }
        let auth_key = raw.auth_key.filter(|k| !k.is_empty());
        let control_url = match raw
            .control_url
            .as_deref()
            .filter(|u| !u.is_empty())
            .unwrap_or(DEFAULT_CONTROL_URL)
            .parse::<ControlUrl>()
        {
            Ok(url) => Some(url),
            Err(e) => {
                errors.push(error("/control_url", e.to_string()));
                None
            }
        };
        let hostname = raw.hostname.filter(|h| !h.is_empty());
        if hostname
            .as_ref()
            .is_some_and(|h| h.len() > 63 || h.chars().any(|c| c.is_control()))
        {
            errors.push(error(
                "/hostname",
                "expected a name of at most 63 characters",
            ));
        }
        let pem = match raw.tls.certificate {
            None => None,
            Some(Pem::One(s)) => Some(s.into_bytes()),
            Some(Pem::Lines(lines)) => Some(lines.join("\n").into_bytes()),
        };
        if pem.as_ref().is_some_and(|p| !valid_pem(p)) {
            errors.push(error("/tls/certificate", "invalid PEM certificate"));
        }
        let certificate_path = raw.tls.certificate_path.map(PathBuf::from);
        if certificate_path
            .as_ref()
            .is_some_and(|p| p.as_os_str().is_empty())
        {
            errors.push(error("/tls/certificate_path", "empty path"));
        }
        if !errors.is_empty() {
            return Err(errors);
        }
        Ok(Self {
            state_directory,
            auth_key,
            control_url: control_url.expect("no errors"),
            ephemeral: raw.ephemeral,
            hostname,
            accept_routes: raw.accept_routes,
            extra_ca_pem: pem,
            certificate_path,
            exit_node,
            exit_node_allow_lan_access: raw.exit_node_allow_lan_access,
            advertise_routes,
            advertise_exit_node: raw.advertise_exit_node,
            advertise_tags: raw.advertise_tags,
            udp_timeout,
            taildrop_directory: raw
                .taildrop_directory
                .filter(|d| !d.is_empty())
                .map(PathBuf::from),
            direct: raw.direct.unwrap_or(true),
            wake_relay_probe: raw.wake_relay_probe.unwrap_or(true),
            listen_port: raw.listen_port.unwrap_or(0),
        })
    }

    /// Every extra trusted CA certificate: the inline ones, then the file's,
    /// with a relative path resolved by `resolve`.
    pub(crate) fn certificates(
        &self,
        resolve: impl Fn(&Path) -> PathBuf,
    ) -> Result<Option<Vec<u8>>, String> {
        let mut pem = self.extra_ca_pem.clone();
        if let Some(path) = &self.certificate_path {
            let path = resolve(path);
            let bytes = std::fs::read(&path).map_err(|e| {
                format!("tls.certificate_path: cannot read {}: {e}", path.display())
            })?;
            if !valid_pem(&bytes) {
                return Err(format!(
                    "tls.certificate_path: {}: invalid PEM certificate",
                    path.display()
                ));
            }
            let all = pem.get_or_insert_with(Vec::new);
            if !all.is_empty() {
                all.push(b'\n');
            }
            all.extend_from_slice(&bytes);
        }
        Ok(pem)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn defaults_and_errors() {
        let s = Settings::from_json(&json!({})).unwrap();
        assert_eq!(s.state_directory, None);
        assert_eq!(s.control_url.to_string(), DEFAULT_CONTROL_URL);
        assert!(!s.accept_routes && s.auth_key.is_none() && s.hostname.is_none());
        assert!(s.direct);
        assert!(
            !Settings::from_json(&json!({"direct": false}))
                .unwrap()
                .direct
        );
        let s = Settings::from_json(&json!({
            "state_directory": "/var/lib/ts", "auth_key": "tskey-placeholder",
            "control_url": "https://headscale.example:8443", "hostname": "box",
            "accept_routes": true, "ephemeral": true,
            "exit_node": "", "advertise_routes": [], "system_interface": false, "listen_port": 0
        }))
        .unwrap();
        assert_eq!(s.control_url.to_string(), "https://headscale.example:8443");
        assert!(s.accept_routes && s.ephemeral);
        assert_eq!(s.udp_timeout, DEFAULT_UDP_TIMEOUT);
        assert!(s.exit_node.is_none() && s.routable_ips().is_empty());
        let s = Settings::from_json(&json!({
            "exit_node": " gateway ", "exit_node_allow_lan_access": true,
            "advertise_routes": ["192.168.1.1/24", "10.0.0.0/8", "192.168.1.0/24"],
            "advertise_exit_node": true, "advertise_tags": ["tag:router"], "udp_timeout": "90s",
            "taildrop_directory": "Taildrop"
        }))
        .unwrap();
        assert_eq!(s.exit_node.as_deref(), Some("gateway"));
        assert!(s.exit_node_allow_lan_access && s.advertise_exit_node);
        assert_eq!(
            s.routable_ips()
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>(),
            ["10.0.0.0/8", "192.168.1.0/24", "0.0.0.0/0", "::/0"]
        );
        assert_eq!(s.udp_timeout, Duration::from_secs(90));
        assert_eq!(s.taildrop_directory, Some(PathBuf::from("Taildrop")));
        assert_eq!(
            Settings::from_json(&json!({"listen_port": 41641}))
                .unwrap()
                .listen_port,
            41641
        );
        let errors = Settings::from_json(&json!({
            "control_url": "ftp://x", "listen_port": 41641, "advertise_routes": ["0.0.0.0/0", "x"],
            "advertise_tags": ["server"], "udp_timeout": "soon", "tls": {"certificate": "nope"}
        }))
        .unwrap_err();
        let paths: Vec<_> = errors.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(
            paths,
            [
                "/advertise_routes/0",
                "/advertise_routes/1",
                "/advertise_tags/0",
                "/udp_timeout",
                "/control_url",
                "/tls/certificate"
            ]
        );
        assert!(Settings::from_json(&json!({"unknown": 1})).is_err());
    }
}
