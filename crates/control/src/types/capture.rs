//! Device capture requests and observed system state.
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// How this device captures traffic: the system proxy and the TUN inbound,
/// each on or off. Both off is no capture; both on is allowed.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CaptureSettings {
    /// The system proxy points to a local mixed or HTTP inbound.
    #[serde(default)]
    pub system_proxy: bool,
    /// The TUN inbound captures the device's traffic.
    #[serde(default)]
    pub tun: bool,
    /// The mixed or HTTP inbound for the system proxy. Optional when unique;
    /// only with the system proxy on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inbound: Option<String>,
}

/// A change to device capture: only the ways given change.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CaptureUpdate {
    /// Turn the system proxy on or off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_proxy: Option<bool>,
    /// Turn TUN capture on or off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tun: Option<bool>,
    /// The inbound for the system proxy, when turning it on or moving it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inbound: Option<String>,
}

impl CaptureSettings {
    /// These settings with `update` applied. Turning the system proxy off
    /// forgets its inbound.
    pub fn updated(&self, update: &CaptureUpdate) -> Self {
        let system_proxy = update.system_proxy.unwrap_or(self.system_proxy);
        Self {
            system_proxy,
            tun: update.tun.unwrap_or(self.tun),
            inbound: if system_proxy {
                update.inbound.clone().or_else(|| self.inbound.clone())
            } else {
                None
            },
        }
    }
}

/// Rivulet's capture as read back from the system, each way on or off, or
/// null when it could not be read.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CaptureActual {
    /// Whether the effective system proxy is Rivulet's.
    pub system_proxy: Option<bool>,
    /// Whether the TUN interface and all its routes are in place.
    pub tun: Option<bool>,
}

/// Desired and observed capture state on the device serving the request.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CaptureStatus {
    /// Name of the device, when available.
    pub device_name: Option<String>,
    /// Whether the embedding VPN service controls capture.
    pub platform_controlled: bool,
    /// The saved choice, or the default for this configuration.
    pub desired: CaptureSettings,
    /// Rivulet's capture as observed.
    pub actual: CaptureActual,
    /// Whether the daemon is on standby: then nothing captures, whatever
    /// `desired` says, and `desired` comes back on resuming.
    #[serde(default)]
    pub standby: bool,
    /// Why the desired capture could not be confirmed.
    pub reason: Option<String>,
    /// Effective system proxy settings, if available on this platform.
    pub system_proxy: Option<SystemProxyStatus>,
    /// TUN interface and route observations, if a device is open.
    pub tun: Option<CaptureTunStatus>,
    /// Stable reason and substitution values, when reported.
    #[serde(flatten, default, skip_serializing_if = "Option::is_none")]
    pub details: Option<rivulet_core::reason::Reason>,
}

/// Observed system proxy configuration.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SystemProxyStatus {
    /// Primary network services, possibly different for IPv4 and IPv6.
    pub services: Vec<CaptureNetworkService>,
    /// Effective HTTP proxy.
    pub http: ProxyEndpoint,
    /// Effective HTTPS proxy.
    pub https: ProxyEndpoint,
    /// Effective SOCKS proxy.
    pub socks: ProxyEndpoint,
    /// Whether automatic proxy configuration is enabled.
    pub pac_enabled: bool,
    /// Whether automatic proxy discovery is enabled.
    pub auto_discovery: bool,
    /// Whether Rivulet owns the effective settings.
    pub owned: bool,
}

/// One active network service reported by the OS.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CaptureNetworkService {
    /// SystemConfiguration service ID.
    pub id: String,
    /// Service name shown in System Settings.
    pub name: Option<String>,
}

/// One protocol's effective proxy settings.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ProxyEndpoint {
    /// Whether the proxy is enabled.
    pub enabled: bool,
    /// Host from the system settings.
    pub host: Option<String>,
    /// Port from the system settings.
    pub port: Option<u16>,
}

/// TUN interface and route observations.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CaptureTunStatus {
    /// Result and resolver scope observed at the last system wake.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wake_dns: Option<crate::Reason>,
    /// Interface for the TUN inbound.
    pub interface: String,
    /// Whether the interface is still present. Null if the platform owns it.
    pub interface_present: Option<bool>,
    /// Configured capture routes seen in the routing table. Null if unreadable.
    pub routes_present: Option<Vec<String>>,
    /// Configured capture routes missing from the routing table, if readable.
    pub routes_missing: Option<Vec<String>>,
    /// Why the OS routes could not be read.
    pub reason: Option<String>,
    /// Stable reason and substitution values, when reported.
    #[serde(flatten, default, skip_serializing_if = "Option::is_none")]
    pub details: Option<rivulet_core::reason::Reason>,
}

/// A change in desired capture or observed system state.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CaptureChange {
    /// True when a system observation changed without a capture.set request.
    pub external: bool,
    /// The latest state.
    pub status: CaptureStatus,
    /// Stable reason and substitution values, when reported.
    #[serde(flatten, default, skip_serializing_if = "Option::is_none")]
    pub details: Option<rivulet_core::reason::Reason>,
}

/// Local settings and the generation to supply with the next change.
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
pub struct DeviceSettings {
    /// Current generation.
    pub generation: u64,
    /// Settings for this machine.
    pub settings: serde_json::Value,
}

/// Replace device settings by item. Null removes an item.
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DeviceUpdate {
    /// Generation at which the settings were read. A later one that left them
    /// as they were is no conflict.
    pub base_generation: u64,
    /// Top-level replacements. Endpoint identities are replaced by name.
    pub changes: serde_json::Map<String, serde_json::Value>,
}

impl std::fmt::Debug for DeviceSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeviceSettings")
            .field("generation", &self.generation)
            .finish_non_exhaustive()
    }
}
impl std::fmt::Debug for DeviceUpdate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeviceUpdate")
            .field("base_generation", &self.base_generation)
            .finish_non_exhaustive()
    }
}

/// Whether the daemon is on standby (`standby.get`, `standby.set`). On
/// standby no inbound listens, no endpoint runs and nothing captures the
/// device's traffic; the control socket and the control HTTP port stay.
/// The state is kept in the device settings, so it holds across restarts.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Standby {
    /// On standby.
    pub standby: bool,
}
