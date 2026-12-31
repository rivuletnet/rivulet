//! The `wireguard` endpoint: this machine as a WireGuard peer. Connections
//! and UDP sessions through it leave from its addresses inside the tunnel,
//! through a userspace network stack, to the peer whose allowed IPs hold
//! the destination; what the peers open arrives as flows of the endpoint's
//! inbound. The WireGuard protocol itself is `rivulet-wireguard`, shared
//! with the Tailscale endpoint.
//!
//! Without `detour` the datagrams go through the engine's direct UDP
//! sockets (bound to the real interface while a TUN inbound routes
//! traffic); with it, through one UDP session of that outbound.
#![deny(missing_docs)]

mod endpoint;
mod settings;
mod udp;

use endpoint::{Start, Way, WireGuardEndpoint};
use rivulet_core::{
    addr::DomainName,
    component::{
        BuildContext, BuildError, Capabilities, ComponentRef, Dialer, Endpoint, EndpointFactory,
        SettingsError, SettingsFactory, UdpSupport, ValidatedSettings,
    },
};
pub use settings::{DEFAULT_MTU, DEFAULT_UDP_TIMEOUT, Peer, PeerAddress, Settings};
use std::sync::Arc;

/// The type name in the configuration.
pub const TYPE: &str = "wireguard";

/// Builds `wireguard` endpoints.
#[derive(Debug, Default)]
pub struct WireGuardFactory;

fn settings(validated: &ValidatedSettings) -> Result<&Settings, BuildError> {
    validated
        .downcast_ref::<Settings>()
        .ok_or_else(|| "settings were not validated by this factory".into())
}

/// The engine's direct outbound; builders other than the engine get plain
/// system sockets.
fn direct_dialer(ctx: &BuildContext) -> Arc<dyn Dialer> {
    ctx.direct_dialer.clone().unwrap_or_else(|| {
        Arc::new(rivulet_transport::SystemDialer::new(
            ctx.resolver.clone(),
            ctx.pool.clone(),
            ctx.cancel.clone(),
            rivulet_transport::DialOptions {
                strategy: ctx.strategy,
                ..rivulet_transport::DialOptions::default()
            },
        ))
    })
}

impl SettingsFactory for WireGuardFactory {
    fn type_name(&self) -> &'static str {
        TYPE
    }
    fn validate(&self, value: &serde_json::Value) -> Result<ValidatedSettings, Vec<SettingsError>> {
        Settings::from_json(value).map(|s| Box::new(s) as ValidatedSettings)
    }
    fn capabilities(&self, _: &ValidatedSettings) -> Capabilities {
        Capabilities {
            tcp: true,
            udp: UdpSupport::Native,
            multiplexed: false,
            requires_privilege: false,
        }
    }
    fn references(&self, _: &ValidatedSettings) -> Vec<ComponentRef> {
        Vec::new()
    }
    fn effective_fields(
        &self,
        settings: &ValidatedSettings,
    ) -> Vec<(&'static str, rivulet_core::component::FactValue)> {
        use rivulet_core::component::FactValue;
        let Some(s) = settings.downcast_ref::<Settings>() else {
            return Vec::new();
        };
        vec![
            ("mtu", FactValue::Number(s.mtu as u64)),
            ("listen_port", FactValue::Number(s.listen_port.into())),
            (
                "address",
                FactValue::List(s.address.iter().map(ToString::to_string).collect()),
            ),
            ("private_key", FactValue::Flag(true)),
            (
                "udp_timeout",
                FactValue::Text(format!("{}ms", s.udp_timeout.as_millis())),
            ),
        ]
    }
    fn server_name(&self, validated: &ValidatedSettings) -> Option<DomainName> {
        settings(validated)
            .ok()?
            .peers
            .iter()
            .find_map(|p| match &p.endpoint {
                Some((PeerAddress::Name(name), _)) => DomainName::new(name).ok(),
                _ => None,
            })
    }
    fn server_domains(&self, validated: &ValidatedSettings) -> Vec<(String, DomainName)> {
        let Ok(settings) = settings(validated) else {
            return vec![];
        };
        settings
            .peers
            .iter()
            .enumerate()
            .filter_map(|(index, peer)| match &peer.endpoint {
                Some((PeerAddress::Name(name), _)) => Some((
                    format!("peers/{index}/address"),
                    DomainName::new(name).ok()?,
                )),
                _ => None,
            })
            .collect()
    }
}

impl EndpointFactory for WireGuardFactory {
    fn build(
        &self,
        validated: &ValidatedSettings,
        ctx: BuildContext,
    ) -> Result<Arc<dyn Endpoint>, BuildError> {
        let s = settings(validated)?;
        let tag = ctx.tag.clone().ok_or("the endpoint needs its tag")?;
        let direct = direct_dialer(&ctx);
        // Without a detour the engine hands its direct outbound as the
        // dialer: then the datagrams take the direct sockets, which batch.
        let detoured = !Arc::ptr_eq(&ctx.dialer, &direct);
        let way = match (&ctx.direct_udp, detoured) {
            (Some(binder), false) => Way::Direct(binder.clone()),
            _ => Way::Detour(ctx.dialer.clone()),
        };
        let endpoint = WireGuardEndpoint::build(
            Start {
                observer: ctx.direct_udp.clone(),
                settings: s,
                tag,
                way,
                direct,
                resolver: ctx.destination_resolver.clone(),
                peer_resolver: ctx.node_resolver.clone(),
                strategy: ctx.strategy,
                pool: ctx.pool.clone(),
            },
            ctx.inherited.clone(),
        )?;
        Ok(endpoint)
    }
}
